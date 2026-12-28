use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAX_KEY_SIZE: usize = 8192;
const ISSUER: &str = "sourcehat";
const AUDIENCE: &str = "openemployee-enterprise";
const ALGORITHM: &str = "EdDSA";
const MEDIA_TYPE: &str = "openemployee-license+jws";
const VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum Invalid {
    #[error("the official build does not have an issuer verification key")]
    IssuerUnavailable,
    #[error("invalid entitlement")]
    Token,
    #[error("entitlement was issued to a different organization")]
    Organization,
    #[error("entitlement has expired")]
    Expired,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    alg: String,
    typ: String,
    kid: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Grant {
    Enterprise,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Claims {
    pub version: u32,
    pub iss: String,
    pub aud: String,
    pub organization_id: Uuid,
    pub license_id: Uuid,
    pub revision: u32,
    pub grant: Grant,
    pub valid_from: DateTime<Utc>,
    pub valid_until: DateTime<Utc>,
}

#[derive(Clone)]
pub struct Verifier {
    key: Option<VerifyingKey>,
    kid: String,
}

impl Verifier {
    pub fn identity(&self) -> Result<serde_json::Value, Invalid> {
        let key = self.key.as_ref().ok_or(Invalid::IssuerUnavailable)?;
        Ok(serde_json::json!({
            "entitlement_key_id": self.kid,
            "entitlement_public_key_sha256": openemployee_domain::sha256(key.as_bytes()),
            "issuer": ISSUER,
            "audience": AUDIENCE,
            "algorithm": ALGORITHM,
            "type": MEDIA_TYPE,
            "version": VERSION
        }))
    }

    pub fn distribution() -> Result<Self, Invalid> {
        let key = option_env!("OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY")
            .map(|source| {
                let raw = URL_SAFE_NO_PAD
                    .decode(source.trim())
                    .map_err(|_| Invalid::Token)?;
                let bytes = <&[u8; 32]>::try_from(raw.as_slice()).map_err(|_| Invalid::Token)?;
                VerifyingKey::from_bytes(bytes).map_err(|_| Invalid::Token)
            })
            .transpose()?;
        let kid = option_env!("OPENEMPLOYEE_ENTITLEMENT_KEY_ID").unwrap_or("sourcehat-1");
        if key.as_ref().is_some_and(VerifyingKey::is_weak) || kid.is_empty() || kid.len() > 96 {
            return Err(Invalid::Token);
        }
        Ok(Self {
            key,
            kid: kid.into(),
        })
    }

    pub fn check(&self, compact: &str, organization: Uuid) -> Result<Claims, Invalid> {
        let key = self.key.as_ref().ok_or(Invalid::IssuerUnavailable)?;
        if compact.len() > MAX_KEY_SIZE {
            return Err(Invalid::Token);
        }
        let (message, signature) = compact.rsplit_once('.').ok_or(Invalid::Token)?;
        let (header, payload) = message.split_once('.').ok_or(Invalid::Token)?;
        let sig = Signature::from_slice(
            &URL_SAFE_NO_PAD
                .decode(signature)
                .map_err(|_| Invalid::Token)?,
        )
        .map_err(|_| Invalid::Token)?;
        key.verify_strict(message.as_bytes(), &sig)
            .map_err(|_| Invalid::Token)?;
        let header: Header =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).map_err(|_| Invalid::Token)?)
                .map_err(|_| Invalid::Token)?;
        if header.alg != ALGORITHM || header.typ != MEDIA_TYPE || header.kid != self.kid {
            return Err(Invalid::Token);
        }
        let claims: Claims = serde_json::from_slice(
            &URL_SAFE_NO_PAD
                .decode(payload)
                .map_err(|_| Invalid::Token)?,
        )
        .map_err(|_| Invalid::Token)?;
        if claims.version != VERSION
            || claims.iss != ISSUER
            || claims.aud != AUDIENCE
            || claims.license_id.is_nil()
            || claims.revision == 0
            || claims.valid_until <= claims.valid_from
        {
            return Err(Invalid::Token);
        }
        if claims.organization_id != organization {
            return Err(Invalid::Organization);
        }
        Ok(claims)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    pub fn signer() -> (SigningKey, Verifier) {
        let fixture = SigningKey::from_bytes(&[0x3b; 32]);
        let verifier = Verifier {
            key: Some(fixture.verifying_key()),
            kid: "fixture".into(),
        };
        (fixture, verifier)
    }

    pub fn issue(key: &SigningKey, claims: &Claims) -> String {
        issue_with_header(
            key,
            claims,
            json!({"alg":"EdDSA","typ":"openemployee-license+jws","kid":"fixture"}),
        )
    }

    fn issue_with_header(key: &SigningKey, claims: &Claims, header: serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).unwrap());
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
        let message = format!("{header}.{payload}");
        let signature = URL_SAFE_NO_PAD.encode(key.sign(message.as_bytes()).to_bytes());
        format!("{message}.{signature}")
    }

    pub fn claims(org: Uuid, now: DateTime<Utc>) -> Claims {
        Claims {
            version: 1,
            iss: ISSUER.into(),
            aud: AUDIENCE.into(),
            organization_id: org,
            license_id: Uuid::new_v4(),
            revision: 1,
            grant: Grant::Enterprise,
            valid_from: now - chrono::Duration::hours(1),
            valid_until: now + chrono::Duration::days(30),
        }
    }

    #[test]
    fn verifier_identity_matches_the_key_that_checks_the_term() {
        let (key, verifier) = signer();
        let identity = verifier.identity().unwrap();
        assert_eq!(
            identity["entitlement_public_key_sha256"],
            openemployee_domain::sha256(key.verifying_key().as_bytes())
        );
        let org = Uuid::new_v4();
        let mut term = claims(org, Utc::now());
        let header = json!({"kid":identity["entitlement_key_id"],
            "typ":identity["type"],"alg":identity["algorithm"]});
        let signed = issue_with_header(&key, &term, header);
        assert_eq!(verifier.check(&signed, org).unwrap(), term);
        assert_eq!(identity["issuer"], term.iss);
        assert_eq!(identity["audience"], term.aud);
        assert_eq!(identity["version"], term.version);
        term.iss = "unrecognized-issuer".into();
        assert!(verifier.check(&issue(&key, &term), org).is_err());
        let missing = Verifier {
            key: None,
            kid: "fixture".into(),
        };
        assert!(matches!(
            missing.identity(),
            Err(Invalid::IssuerUnavailable)
        ));
    }

    #[test]
    fn verifies_signed_claims_for_the_exact_issuer_key_algorithm_and_org() {
        let (key, verifier) = signer();
        let org = Uuid::new_v4();
        let expected = claims(org, Utc::now());
        let compact = issue(&key, &expected);
        assert_eq!(verifier.check(&compact, org).unwrap(), expected);
        assert!(matches!(
            verifier.check(&compact, Uuid::new_v4()),
            Err(Invalid::Organization)
        ));
        let tampered = compact.replace('.', "/");
        assert!(verifier.check(&tampered, org).is_err());
        let other_algorithm = issue_with_header(
            &key,
            &expected,
            json!({"alg":"none","typ":"openemployee-license+jws","kid":"fixture"}),
        );
        assert!(verifier.check(&other_algorithm, org).is_err());
        let other_key = SigningKey::from_bytes(&[0x44; 32]);
        assert!(verifier.check(&issue(&other_key, &expected), org).is_err());
    }
}
