// Copyright (C) 2026 themadorg
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! ACME paths that run without Let's Encrypt: the HTTP-01 responder,
//! certificate inspection, and the checks `obtain_certificate` makes before it
//! contacts the CA.

use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};

use chatmail_acme::{
    cert_needs_renewal, obtain_certificate, parse_http_listen, read_certificate_info,
    CertIssuerKind, ObtainOptions,
};
use openssl::asn1::Asn1Time;
use openssl::ec::{EcGroup, EcKey};
use openssl::hash::MessageDigest;
use openssl::nid::Nid;
use openssl::pkey::{PKey, Private};
use openssl::rsa::Rsa;
use openssl::x509::extension::SubjectAlternativeName;
use openssl::x509::{X509NameBuilder, X509};

// ------------------------------------------------------------- certificates

fn name(cn: &str, org: Option<&str>) -> openssl::x509::X509Name {
    let mut b = X509NameBuilder::new().unwrap();
    if let Some(o) = org {
        b.append_entry_by_text("O", o).unwrap();
    }
    b.append_entry_by_text("CN", cn).unwrap();
    b.build()
}

fn build_cert(
    key: &PKey<Private>,
    subject_cn: &str,
    issuer: Option<(&str, &str, &PKey<Private>)>,
    sans: &[&str],
    days: u32,
    digest: Option<MessageDigest>,
) -> X509 {
    let mut b = X509::builder().unwrap();
    b.set_version(2).unwrap();
    b.set_pubkey(key).unwrap();
    let subject = name(subject_cn, None);
    b.set_subject_name(&subject).unwrap();
    let (issuer_name, sign_key) = match issuer {
        Some((cn, org, k)) => (name(cn, Some(org)), k),
        None => (name(subject_cn, None), key),
    };
    b.set_issuer_name(&issuer_name).unwrap();
    b.set_not_before(&Asn1Time::days_from_now(0).unwrap())
        .unwrap();
    b.set_not_after(&Asn1Time::days_from_now(days).unwrap())
        .unwrap();
    if !sans.is_empty() {
        let mut san = SubjectAlternativeName::new();
        for s in sans {
            if s.parse::<std::net::IpAddr>().is_ok() {
                san.ip(s);
            } else {
                san.dns(s);
            }
        }
        let ext = san.build(&b.x509v3_context(None, None)).unwrap();
        b.append_extension(ext).unwrap();
    }
    let digest = digest.unwrap_or_else(MessageDigest::sha256);
    b.sign(sign_key, digest).unwrap();
    b.build()
}

fn ec_key(nid: Nid) -> PKey<Private> {
    PKey::from_ec_key(EcKey::generate(&EcGroup::from_curve_name(nid).unwrap()).unwrap()).unwrap()
}

fn write(dir: &Path, name: &str, cert: &X509) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, cert.to_pem().unwrap()).unwrap();
    p
}

#[test]
fn certificate_info_for_each_key_type_and_issuer() {
    let dir = tempfile::tempdir().unwrap();
    assert!(read_certificate_info(&dir.path().join("missing.pem"))
        .unwrap()
        .is_none());
    let garbage = dir.path().join("garbage.pem");
    std::fs::write(&garbage, "not pem").unwrap();
    assert!(read_certificate_info(&garbage).is_err());

    let rsa = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
    let cert = build_cert(
        &rsa,
        "example.org",
        None,
        &["example.org", "2001:db8::1"],
        90,
        None,
    );
    let info = read_certificate_info(&write(dir.path(), "rsa.pem", &cert))
        .unwrap()
        .unwrap();
    assert_eq!(info.key_algorithm, "rsa-2048");
    assert_eq!(info.issuer_kind, CertIssuerKind::SelfSigned);
    assert!(
        info.subject_alt_names.contains(&"2001:db8::1".to_string()),
        "{info:?}"
    );
    assert!((88..=90).contains(&info.days_remaining), "{info:?}");

    let ca = ec_key(Nid::X9_62_PRIME256V1);
    for (nid, want) in [
        (Nid::SECP384R1, "ecdsa-p384"),
        (Nid::SECP521R1, "ecdsa-p521"),
        (Nid::SECP256K1, "ecdsa-secp256k1"),
    ] {
        let key = ec_key(nid);
        let cert = build_cert(
            &key,
            "mail.example.org",
            Some(("R11", "Let's Encrypt", &ca)),
            &["mail.example.org", "203.0.113.5"],
            30,
            None,
        );
        let info = read_certificate_info(&write(dir.path(), "ec.pem", &cert))
            .unwrap()
            .unwrap();
        assert_eq!(info.key_algorithm, want);
        assert_eq!(info.issuer_kind, CertIssuerKind::LetsEncrypt);
        assert!(info.subject_alt_names.contains(&"203.0.113.5".to_string()));
    }

    let ed = PKey::generate_ed25519().unwrap();
    let cert = build_cert(
        &ed,
        "example.org",
        Some(("Corp CA", "Example Corp", &ed)),
        &[],
        10,
        Some(MessageDigest::null()),
    );
    let info = read_certificate_info(&write(dir.path(), "ed.pem", &cert))
        .unwrap()
        .unwrap();
    assert_eq!(info.key_algorithm, "ed25519");
    assert_eq!(info.issuer_kind, CertIssuerKind::Other);
    assert!(info.subject_alt_names.is_empty());
}

#[test]
fn http_listen_parsing() {
    assert!(parse_http_listen("nope").is_err());
    assert_eq!(parse_http_listen("127.0.0.1:80").unwrap().port(), 80);
}

#[test]
fn renewal_threshold() {
    let dir = tempfile::tempdir().unwrap();
    assert!(cert_needs_renewal(&dir.path().join("none.pem"), 30).unwrap());
    let key = ec_key(Nid::X9_62_PRIME256V1);
    let p = write(
        dir.path(),
        "c.pem",
        &build_cert(&key, "a.example", None, &[], 10, None),
    );
    assert!(cert_needs_renewal(&p, 30).unwrap());
    assert!(!cert_needs_renewal(&p, 5).unwrap());
    std::fs::write(&p, "junk").unwrap();
    assert!(cert_needs_renewal(&p, 5).is_err());
}

// ---------------------------------------------------- obtain preconditions

fn opts(dir: &Path, domain: &str, http_listen: SocketAddr) -> ObtainOptions {
    ObtainOptions {
        domain: domain.into(),
        email: "ops@example.org".into(),
        state_dir: dir.to_path_buf(),
        cert_path: None,
        key_path: None,
        http_listen,
        staging: true,
        skip_if_valid: true,
    }
}

#[tokio::test]
async fn obtain_keeps_a_valid_certificate_without_contacting_the_ca() {
    let dir = tempfile::tempdir().unwrap();
    let key = ec_key(Nid::X9_62_PRIME256V1);
    let certs = dir.path().join("certs");
    std::fs::create_dir_all(&certs).unwrap();
    write(
        &certs,
        "fullchain.pem",
        &build_cert(&key, "mail.example.org", None, &[], 80, None),
    );

    // Port 1 cannot be bound, so reaching the CA step would fail.
    let unbindable: SocketAddr = "127.0.0.1:1".parse().unwrap();
    obtain_certificate(&opts(dir.path(), "mail.example.org", unbindable))
        .await
        .unwrap();
    // IP certificates are short-lived: renew within days, so 80 days is fine.
    obtain_certificate(&opts(dir.path(), "9.9.9.9", unbindable))
        .await
        .unwrap();

    let o = opts(dir.path(), "mail.example.org", unbindable);
    assert_eq!(o.cert_path(), dir.path().join("certs/fullchain.pem"));
    assert_eq!(o.key_path(), dir.path().join("certs/privkey.pem"));
    assert_eq!(
        o.account_key_path(),
        dir.path().join("autocert/account.key.pem")
    );
    assert_eq!(
        o.le_account_path(),
        dir.path().join("autocert/le-account.json")
    );
}

#[tokio::test]
async fn obtain_refuses_bad_domains_and_busy_ports_before_the_ca() {
    let dir = tempfile::tempdir().unwrap();
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = busy.local_addr().unwrap();
    for domain in ["", "localhost", "printer.local", "nodot"] {
        let err = obtain_certificate(&opts(dir.path(), domain, addr))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("domain"), "{domain:?}: {err}");
    }
    // Private and documentation IPs are not valid ACME IP identifiers.
    assert!(obtain_certificate(&opts(dir.path(), "203.0.113.7", addr))
        .await
        .is_err());
    assert!(obtain_certificate(&opts(dir.path(), "10.0.0.1", addr))
        .await
        .is_err());

    for domain in ["mail.example.org", "9.9.9.9"] {
        let err = obtain_certificate(&opts(dir.path(), domain, addr))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains(&addr.port().to_string()), "{domain}: {err}");
    }
}
