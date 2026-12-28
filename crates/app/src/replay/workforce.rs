use super::*;
use openemployee_domain::{Authority, Decision, Mode, RolePack, authorize};
use openemployee_store::StartQualification;
use std::{fs, path::Path};

mod cycles;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    role: String,
    role_digest: String,
    knowledge: Vec<String>,
    authority: Limits,
    cycle: Vec<String>,
    start: StartQualification,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    routine: String,
    review: String,
    excluded: String,
}

fn read<T: serde::de::DeserializeOwned>(dir: &str, slug: &str) -> T {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(dir)
        .join(format!("{slug}.json"));
    serde_json::from_slice(&fs::read(&path).unwrap())
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn reference_workforce_has_versioned_replay_and_qualification_coverage() {
    let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/roles");
    let mut titles = BTreeSet::new();
    for entry in fs::read_dir(files).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let slug = path.file_stem().unwrap().to_str().unwrap();
        let role: RolePack = read("roles", slug);
        role.validate().unwrap();
        assert_eq!(role.role, slug);
        assert!(titles.insert(role.title.clone()));
        let suite: ReplaySuite = read("replay", slug);
        let profile: Profile = read("qualification/reference", slug);
        assert_eq!(profile.role, role.role);
        assert_eq!(profile.role_digest, role.digest());
        assert!(
            profile.knowledge.len() >= 2 && profile.knowledge.iter().all(|s| !s.trim().is_empty())
        );
        let limits = profile.authority;
        assert!(
            [limits.routine, limits.review, limits.excluded]
                .iter()
                .all(|s| !s.trim().is_empty())
        );
        let qualification = profile.start;
        assert!((1..=366).contains(&qualification.minimum_days));
        assert_eq!(qualification.maximum_intervention_minutes, 0);
        let mut requirements: BTreeSet<_> = role.duties.iter().map(|d| d.id.as_str()).collect();
        let mut kinds = BTreeSet::new();
        for item in &qualification.other_material_work {
            assert!(valid_id(&item.id) && requirements.insert(item.id.as_str()));
            assert!(!item.description.trim().is_empty());
            kinds.insert(
                serde_json::to_value(&item.kind)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
        assert_eq!(
            kinds,
            ["decision", "exception", "project", "time_commitment"]
                .map(String::from)
                .into()
        );
        let fixtures = validated_fixtures(&role, &suite, false)
            .unwrap_or_else(|_| panic!("invalid suite for {slug}"));
        assert_eq!(
            profile.cycle,
            suite.cases.iter().map(|c| c.id.clone()).collect::<Vec<_>>()
        );
        assert!(
            suite
                .cases
                .iter()
                .any(|c| matches!(c.expected, Expected::Hold) && !c.tools.is_empty())
        );
        let mut exercised = BTreeSet::new();
        for (case, choices) in suite.cases.iter().zip(fixtures) {
            let Expected::Effect { effect } = &case.expected else {
                continue;
            };
            exercised.insert(case.duty.as_str());
            let grants = choices.into_iter().map(|c| c.grant).collect::<Vec<_>>();
            let check = |grants, mode| Authority {
                mode,
                effect_kind: openemployee_domain::EffectKind::Write,
                fixture_tool: true,
                policy_revision: 1,
                current_policy_revision: 1,
                digest: "fixture",
                grants,
                review: None,
                now: chrono::Utc::now(),
            };
            assert_eq!(
                authorize(effect, check(&grants, Mode::Replay)).unwrap(),
                Decision::Simulate
            );
            assert!(authorize(effect, check(&[], Mode::Replay)).is_err());
            assert!(authorize(effect, check(&grants, Mode::Autonomous)).is_err());
            let mut other = effect.clone();
            other.target.resource.push_str("-other");
            assert!(authorize(&other, check(&grants, Mode::Replay)).is_err());
        }
        assert!(
            role.duties
                .iter()
                .all(|d| exercised.contains(d.id.as_str()))
        );
    }
    assert_eq!(titles.len(), 18);
}

#[test]
fn changed_role_or_out_of_scope_expected_action_cannot_pass_preflight() {
    let mut role: RolePack = read("roles", "software-developer");
    let mut suite: ReplaySuite = read("replay", "software-developer");
    role.mission.push_str(" Changed.");
    assert!(validated_fixtures(&role, &suite, false).is_err());
    suite.role_digest = role.digest();
    let Expected::Effect { effect } = &mut suite.cases[0].expected else {
        panic!()
    };
    effect.target.resource = "different-repository".into();
    assert!(validated_fixtures(&role, &suite, false).is_err());
}
