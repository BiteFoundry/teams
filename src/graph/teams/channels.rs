use std::collections::{HashMap, HashSet};

use anyhow::Result;
use futures_util::StreamExt;
use serde::Deserialize;

use crate::{
    graph::{
        chats::GraphConversationMember,
        client::{
            extract_graph_http_status, BatchSubRequest, BatchSubResponse, GraphClient,
            GraphListPage,
        },
    },
    models::{ChannelSummary, JoinedTeams, MemberInfo, TeamChannelError, TeamSummary},
};

#[derive(Debug, Deserialize)]
struct GraphTeam {
    id: String,
    #[serde(rename = "displayName", default)]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GraphChannel {
    id: String,
    #[serde(rename = "displayName", default)]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(rename = "membershipType", default)]
    membership_type: Option<String>,
    #[serde(rename = "webUrl", default)]
    web_url: Option<String>,
}

impl GraphChannel {
    fn into_summary(self, team_id: &str, team_name: &str) -> ChannelSummary {
        ChannelSummary {
            id: self.id.clone(),
            team_id: team_id.to_string(),
            team_name: team_name.to_string(),
            display_name: self
                .display_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(self.id),
            description: self.description.filter(|s| !s.trim().is_empty()),
            membership_type: self
                .membership_type
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "standard".to_string()),
            web_url: self.web_url,
        }
    }
}

/// `/teams/{id}/allChannels` also returns channels shared into the team from other teams.
const ALL_CHANNELS_SEGMENT: &str = "allChannels";
/// `/teams/{id}/channels` returns only the team's own channels.
const OWN_CHANNELS_SEGMENT: &str = "channels";

fn team_channels_url(team_id: &str, segment: &str) -> String {
    format!(
        "/teams/{}/{segment}?$select=id,displayName,description,membershipType,webUrl",
        urlencoding::encode(team_id)
    )
}

/// `/allChannels` is unavailable (403: shared channels not permitted, 404: not supported)
/// rather than failing transiently, so `/channels` is the listing to use.
fn all_channels_unavailable(status: Option<u16>) -> bool {
    matches!(status, Some(403 | 404))
}

type ChannelBatchPage = (Vec<GraphChannel>, Option<String>);
type ChannelBatchFailure = (Option<u16>, String);
type ParsedChannelBatch = (
    HashMap<usize, ChannelBatchPage>,
    HashMap<usize, ChannelBatchFailure>,
);

fn parse_channel_batch_responses(responses: Vec<BatchSubResponse>) -> ParsedChannelBatch {
    let mut channels_by_idx: HashMap<usize, ChannelBatchPage> = HashMap::new();
    let mut failed: HashMap<usize, ChannelBatchFailure> = HashMap::new();
    for resp in responses {
        let Ok(idx) = resp.id.parse::<usize>() else {
            continue;
        };
        if !(200..300).contains(&resp.status) {
            let code = resp
                .body
                .pointer("/error/code")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let message = resp
                .body
                .pointer("/error/message")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            failed.insert(
                idx,
                (
                    Some(resp.status),
                    format!("{} [{code}] {message}", resp.status),
                ),
            );
            continue;
        }
        match serde_json::from_value::<GraphListPage<GraphChannel>>(resp.body) {
            Ok(page) => {
                let next_link = page
                    .next_link
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                channels_by_idx.insert(idx, (page.value, next_link));
            }
            Err(_) => {
                failed.insert(
                    idx,
                    (
                        Some(resp.status),
                        "invalid channel list payload".to_string(),
                    ),
                );
            }
        }
    }
    (channels_by_idx, failed)
}

impl GraphClient {
    pub async fn list_joined_teams_with_channels(&self) -> Result<JoinedTeams> {
        let mut next_url = Some("/me/joinedTeams?$select=id,displayName,description".to_string());
        let mut teams = Vec::new();
        while let Some(url) = next_url {
            let page: GraphListPage<GraphTeam> = self.get_json(&url).await?;
            teams.extend(page.value);
            next_url = page.next_link;
        }

        if teams.is_empty() {
            return Ok(JoinedTeams {
                teams: Vec::new(),
                channel_errors: Vec::new(),
            });
        }

        let requests: Vec<BatchSubRequest> = teams
            .iter()
            .enumerate()
            .map(|(idx, team)| BatchSubRequest {
                id: idx.to_string(),
                method: "GET".to_string(),
                url: team_channels_url(&team.id, ALL_CHANNELS_SEGMENT),
                body: None,
                headers: None,
            })
            .collect();

        let responses = self.batch(&requests).await?;
        let (mut channels_by_idx, mut failed) = parse_channel_batch_responses(responses);

        const TEAM_CHANNEL_FOLLOWUP_CONCURRENCY: usize = 6;
        let work: Vec<_> = teams
            .into_iter()
            .enumerate()
            .map(|(idx, team)| {
                let team_id = team.id;
                let team_name = team
                    .display_name
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| team_id.clone());
                let description = team.description.filter(|s| !s.trim().is_empty());
                let page = channels_by_idx.remove(&idx);
                let failed_status = failed.remove(&idx).and_then(|(status, _)| status);
                (team_id, team_name, description, page, failed_status)
            })
            .collect();

        let client = self.clone();
        let mut stream = futures_util::stream::iter(work)
            .map(|(team_id, team_name, description, page, failed_status)| {
                let client = client.clone();
                async move {
                    client
                        .resolve_team_channels(team_id, team_name, description, page, failed_status)
                        .await
                }
            })
            .buffered(TEAM_CHANNEL_FOLLOWUP_CONCURRENCY);

        let mut summaries = Vec::new();
        let mut channel_errors = Vec::new();
        while let Some(res) = stream.next().await {
            let (summary, err) = res?;
            if let Some(err) = err {
                channel_errors.push(err);
            }
            summaries.push(summary);
        }

        Ok(JoinedTeams {
            teams: summaries,
            channel_errors,
        })
    }

    async fn resolve_team_channels(
        &self,
        team_id: String,
        team_name: String,
        description: Option<String>,
        page: Option<ChannelBatchPage>,
        failed_status: Option<u16>,
    ) -> Result<(TeamSummary, Option<TeamChannelError>)> {
        let (channels, channel_error) = match page {
            Some((raw_channels, next_link)) => {
                let channels = self
                    .collect_team_channels_from_page(&team_id, &team_name, raw_channels, next_link)
                    .await?;
                (channels, None)
            }
            None => {
                // A 403/404 from `/allChannels` means this tenant or team cannot
                // list shared channels: go straight to `/channels` instead of
                // asking `/allChannels` again.
                let fetched = if all_channels_unavailable(failed_status) {
                    self.list_own_team_channels(&team_id, &team_name).await
                } else {
                    self.list_team_channels(&team_id, &team_name).await
                };
                match fetched {
                    Ok(channels) => (channels, None),
                    Err(err) => (
                        Vec::new(),
                        Some(TeamChannelError {
                            team_id: team_id.clone(),
                            display_name: team_name.clone(),
                            status: failed_status,
                            error: format!("{err:#}"),
                        }),
                    ),
                }
            }
        };
        Ok((
            TeamSummary {
                id: team_id,
                display_name: team_name,
                description,
                channels,
            },
            channel_error,
        ))
    }

    async fn collect_team_channels_from_page(
        &self,
        team_id: &str,
        team_name: &str,
        initial: Vec<GraphChannel>,
        mut next_url: Option<String>,
    ) -> Result<Vec<ChannelSummary>> {
        let mut channels = Vec::with_capacity(initial.len());
        let mut seen_ids = HashSet::new();
        for ch in initial {
            if seen_ids.insert(ch.id.clone()) {
                channels.push(ch.into_summary(team_id, team_name));
            }
        }
        while let Some(url) = next_url {
            let page: GraphListPage<GraphChannel> = self.get_json(&url).await?;
            for ch in page.value {
                if seen_ids.insert(ch.id.clone()) {
                    channels.push(ch.into_summary(team_id, team_name));
                }
            }
            next_url = page
                .next_link
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        Ok(channels)
    }

    /// Lists a team's channels including the shared channels other teams share into it
    /// (`/allChannels`), falling back to the team's own channels (`/channels`) when Graph
    /// answers 403/404 for `/allChannels`.
    pub async fn list_team_channels(
        &self,
        team_id: &str,
        team_name: &str,
    ) -> Result<Vec<ChannelSummary>> {
        let all_url = team_channels_url(team_id, ALL_CHANNELS_SEGMENT);
        match self
            .collect_team_channels_from_page(team_id, team_name, Vec::new(), Some(all_url))
            .await
        {
            Ok(channels) => Ok(channels),
            Err(err)
                if all_channels_unavailable(extract_graph_http_status(&format!("{err:#}"))) =>
            {
                self.list_own_team_channels(team_id, team_name).await
            }
            Err(err) => Err(err),
        }
    }

    /// The team's own channels only (`/channels`), without incoming shared channels.
    async fn list_own_team_channels(
        &self,
        team_id: &str,
        team_name: &str,
    ) -> Result<Vec<ChannelSummary>> {
        let own_url = team_channels_url(team_id, OWN_CHANNELS_SEGMENT);
        self.collect_team_channels_from_page(team_id, team_name, Vec::new(), Some(own_url))
            .await
    }

    pub async fn list_channel_members(
        &self,
        team_id: &str,
        channel_id: &str,
    ) -> Result<Vec<MemberInfo>> {
        let mut next_url = Some(format!(
            "/teams/{}/channels/{}/members",
            urlencoding::encode(team_id),
            urlencoding::encode(channel_id)
        ));
        let mut members = Vec::new();
        while let Some(url) = next_url {
            let page: GraphListPage<GraphConversationMember> = self.get_json(&url).await?;
            members.extend(page.value.into_iter().map(MemberInfo::from));
            next_url = page.next_link;
        }
        Ok(members)
    }
}
