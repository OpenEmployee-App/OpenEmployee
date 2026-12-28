//! Only reviewed, synthetic examples ship with the application. No private
//! interview drafts or previously submitted company test suites are exposed.
use openemployee_domain::RolePack;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Clone, Copy)]
struct Template {
    id: &'static str,
    pack: &'static str,
    replay: &'static str,
}

macro_rules! published {
    ($($id:literal),+ $(,)?) => {
        &[$(Template {
            id: $id,
            pack: include_str!(concat!("../../../../fixtures/roles/", $id, ".json")),
            replay: include_str!(concat!("../../../../fixtures/replay/", $id, ".json")),
        },)+]
    };
}

const LIBRARY: &[Template] = published!(
    "billing",
    "customer-success",
    "operations",
    "customer-support",
    "sales-operations",
    "recruiting",
    "procurement",
    "it-service-desk",
    "project-coordination",
    "marketing-operations",
    "data-analyst",
    "quality-assurance",
    "software-developer",
    "security-engineer",
    "product-owner",
    "it-architect",
    "site-reliability",
    "data-engineer"
);

pub(super) fn examples(role: &str, digest: &str) -> Value {
    LIBRARY
        .iter()
        .find(|item| item.id == role)
        .and_then(|item| item.practice(digest))
        .unwrap_or(Value::Null)
}

impl Template {
    fn practice(&self, digest: &str) -> Option<Value> {
        serde_json::from_str::<Value>(self.replay)
            .ok()
            .filter(|suite| {
                suite["role"] == self.id
                    && suite["role_digest"] == digest
                    && suite["cases"]
                        .as_array()
                        .is_some_and(|cases| !cases.is_empty())
            })
    }

    fn preview(&self) -> Option<Value> {
        let pack: RolePack = serde_json::from_str(self.pack).ok()?;
        pack.validate().ok()?;
        if pack.role != self.id {
            return None;
        }
        let digest = pack.digest();
        let suite = self.practice(&digest)?;
        let count = suite["cases"].as_array()?.len();
        Some(json!({"pack":pack,"digest":digest,"practice_count":count}))
    }
}

// Cache only immutable, public content. An invalid pair must not affect a
// different role or the caller's separate publication permission.
pub(super) fn templates() -> &'static [Value] {
    static ITEMS: LazyLock<Vec<Value>> =
        LazyLock::new(|| LIBRARY.iter().filter_map(Template::preview).collect());
    &ITEMS
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    #[test]
    fn practice_matches_every_published_example_without_guessing_a_version() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let mut library = templates().to_vec();
        for file in fs::read_dir(fixtures.join("roles")).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let job: RolePack = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            let path = fixtures.join("replay").join(file.file_name().unwrap());
            let expected: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            let i = library
                .iter()
                .position(|row| row["digest"] == job.digest())
                .unwrap();
            let entry = library.swap_remove(i);
            assert_eq!(entry["pack"], json!(job));
            assert_eq!(
                entry["practice_count"],
                expected["cases"].as_array().unwrap().len()
            );
            assert_eq!(examples(&job.role, &job.digest()), expected);
            assert!(examples(&job.role, "different").is_null());
        }
        assert!(library.is_empty());
        assert!(examples("unlisted", "different").is_null());
    }

    #[test]
    fn omit_only_the_unusable_role_when_a_pack_or_pair_is_broken() {
        let first = LIBRARY[0];
        let cases = [
            Template {
                pack: "not JSON",
                ..first
            },
            Template {
                replay: "{}",
                ..first
            },
            Template {
                replay: LIBRARY[1].replay,
                ..first
            },
            Template {
                id: "renamed",
                ..first
            },
            LIBRARY[1],
        ];
        let usable: Vec<_> = cases.iter().filter_map(Template::preview).collect();
        assert_eq!(usable.len(), 1);
        assert_eq!(usable[0]["pack"]["role"], LIBRARY[1].id);
    }
}
