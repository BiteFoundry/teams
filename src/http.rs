//! Shared HTTP client setup backed by [`bitefoundry_runtime::tls`]: trusts bundled Mozilla
//! roots, the OS trust store, and extra PEM CAs configured via `TEAMS_EXTRA_CA_PEM` (file path
//! or inline `-----BEGIN CERTIFICATE-----` PEM), `SSL_CERT_FILE`, and `NODE_EXTRA_CA_CERTS`.

use anyhow::Result;
use bitefoundry_runtime::tls::{self, CaReport, ExtraCaConfig};

pub(crate) const EXTRA_CA_ENV: &str = "TEAMS_EXTRA_CA_PEM";
pub(crate) const USER_AGENT: &str = concat!("teams-cli/", env!("CARGO_PKG_VERSION"));

/// Start of the recovery hint, also used to give the error the `tls_untrusted_certificate` code.
pub(crate) use bitefoundry_runtime::tls::TLS_UNTRUSTED_MARKER;

pub(crate) fn extra_ca_config() -> ExtraCaConfig {
    ExtraCaConfig::new(EXTRA_CA_ENV).with_user_agent(USER_AGENT)
}

/// A client builder with the shared user agent and extra roots from the environment.
pub(crate) fn client_builder() -> Result<reqwest::ClientBuilder> {
    tls::client_builder(&extra_ca_config())
}

/// Inspects configured extra CA sources in precedence order (for `teams doctor`).
pub(crate) fn inspect_ca_sources() -> std::result::Result<Vec<CaReport>, String> {
    tls::inspect_extra_cas(&extra_ca_config()).map_err(|err| format!("{err:#}"))
}

/// Recovery hint when `err` failed because the server certificate's issuer is unknown.
pub(crate) fn tls_trust_hint(err: &(dyn std::error::Error + 'static)) -> Option<String> {
    tls::is_unknown_issuer(err).then(|| tls::tls_trust_hint(EXTRA_CA_ENV))
}

/// `context` for a failed request, followed by the trust hint when it applies.
pub(crate) fn request_context(context: String, err: &reqwest::Error) -> String {
    match tls_trust_hint(err) {
        Some(hint) => format!("{context}. {hint}"),
        None => context,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, path::PathBuf};

    fn fixture() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tls/test-ca-bundle.pem")
    }

    fn lookup(vars: &[(&str, String)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn extra_ca_bundle_and_inline_pem_load_and_build() {
        let cfg = extra_ca_config();
        let fixture_path = fixture().display().to_string();
        let (builder, reports) =
            tls::client_builder_with(&cfg, lookup(&[(EXTRA_CA_ENV, fixture_path)])).unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].loaded_certs, 2);
        builder.build().unwrap();

        let inline = std::fs::read_to_string(fixture()).unwrap();
        let (builder, reports) =
            tls::client_builder_with(&cfg, lookup(&[(EXTRA_CA_ENV, inline)])).unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].source, "inline PEM");
        assert_eq!(reports[0].loaded_certs, 2);
        builder.build().unwrap();
    }

    #[test]
    fn bad_teams_extra_ca_is_an_error_naming_the_variable() {
        let cfg = extra_ca_config();
        let dir = tempfile::tempdir().unwrap();
        let garbage = dir.path().join("garbage.pem");
        std::fs::write(&garbage, "not a certificate").unwrap();
        for path in [garbage, dir.path().join("missing.pem")] {
            let path_str = path.display().to_string();
            let err = tls::client_builder_with(&cfg, lookup(&[(EXTRA_CA_ENV, path_str.clone())]))
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains(EXTRA_CA_ENV) && msg.contains(&path_str),
                "{msg}"
            );
        }
    }

    #[test]
    fn bad_borrowed_ca_variables_are_skipped() {
        let cfg = extra_ca_config();
        let dir = tempfile::tempdir().unwrap();
        let garbage = dir.path().join("garbage.pem");
        std::fs::write(&garbage, "not a certificate").unwrap();
        let (builder, reports) = tls::client_builder_with(
            &cfg,
            lookup(&[
                ("NODE_EXTRA_CA_CERTS", garbage.display().to_string()),
                (
                    "SSL_CERT_FILE",
                    dir.path().join("missing.pem").display().to_string(),
                ),
            ]),
        )
        .unwrap();
        builder.build().unwrap();
        assert!(reports
            .iter()
            .all(|r| r.loaded_certs == 0 && !r.warnings.is_empty()));
    }

    #[test]
    fn trust_hint_only_for_unknown_issuer() {
        let tls_err = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        let io_err = std::io::Error::new(std::io::ErrorKind::InvalidData, tls_err);
        let hint = tls_trust_hint(&io_err).expect("unknown issuer gets the hint");
        assert!(
            hint.starts_with(TLS_UNTRUSTED_MARKER) && hint.contains(EXTRA_CA_ENV),
            "{hint}"
        );

        let expired = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::Expired),
        );
        assert!(tls_trust_hint(&expired).is_none());
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert!(tls_trust_hint(&refused).is_none());
    }
}
