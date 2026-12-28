use super::*;
use openemployee_domain::{canonical_json, sha256};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use zeroize::Zeroizing;

pub(super) fn generate(key: &Keyring, id: Uuid) -> Result<(String, Vec<u8>), Error> {
    let seed = Keyring::generate();
    let signer = Ed25519KeyPair::from_seed_unchecked(seed.as_ref())
        .map_err(|_| Error::Invalid("signing key"))?;
    let encoded = Zeroizing::new(hex::encode(seed.as_ref()));
    Ok((
        hex::encode(signer.public_key()),
        key.seal_extension("hook.signing", id, &encoded)?,
    ))
}

pub struct Request {
    pub endpoint: String,
    pub attempt: Uuid,
    pub delivery: Uuid,
    pub timestamp: i64,
    pub signature: String,
    pub body: Vec<u8>,
    pub(super) hash: String,
    receiver_key: String,
}

fn envelope(kind: &str, time: i64, attempt: Uuid, hash: &str) -> String {
    format!("openemployee:{kind}:v1\n{time}\n{attempt}\n{hash}")
}

impl Request {
    pub(super) fn sign(
        h: &Hook,
        key: &Keyring,
        delivery: Uuid,
        payload: &Value,
    ) -> Result<Self, Error> {
        let encoded = key.open_extension(
            "hook.signing",
            h.id,
            h.signing_seed.as_deref().ok_or(Error::Denied)?,
        )?;
        let seed =
            Zeroizing::new(hex::decode(encoded.as_str()).map_err(|_| Error::Invalid("hook key"))?);
        let signer =
            Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| Error::Invalid("hook key"))?;
        if hex::encode(signer.public_key()) != h.sender_key {
            return Err(Error::Denied);
        }
        let body = canonical_json(payload);
        let hash = sha256(&body);
        let timestamp = Utc::now().timestamp();
        let attempt = Uuid::new_v4();
        let signature =
            hex::encode(signer.sign(envelope("hook", timestamp, attempt, &hash).as_bytes()));
        Ok(Self {
            endpoint: h.endpoint.clone(),
            attempt,
            delivery,
            timestamp,
            signature,
            body,
            hash,
            receiver_key: h.receiver_key.clone(),
        })
    }

    pub(super) fn verified(&self, response: &Response) -> bool {
        let Some(receipt) = response.receipt.as_deref().filter(|s| s.len() == 128) else {
            return false;
        };
        let (Ok(public), Ok(signature)) = (hex::decode(&self.receiver_key), hex::decode(receipt))
        else {
            return false;
        };
        response.status.is_some_and(|s| (200..300).contains(&s))
            && UnparsedPublicKey::new(&ED25519, public)
                .verify(
                    envelope("receipt", self.timestamp, self.attempt, &self.hash).as_bytes(),
                    &signature,
                )
                .is_ok()
    }
}

/// Only the bounded status and verified signature are retained. The body
/// and other headers of a receiver response have no authority.
pub struct Response {
    pub status: Option<i16>,
    pub receipt: Option<String>,
}

pub struct Challenge {
    pub request: Request,
    pub(super) hook_id: Uuid,
    pub(super) revision: i64,
    pub(super) actor: Uuid,
}
