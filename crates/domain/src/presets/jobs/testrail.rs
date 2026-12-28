//! A comparison of two closed TestRail runs. The model can request only
//! the complete bundle a human selected, never its own subset of cases.
use super::{dns_label, positive_id};
use crate::{Effect, Grant, valid_id};
use serde::Deserialize;
use serde_json::Value;

pub fn cloud_host(host: &str) -> bool {
    host.strip_suffix(".testrail.io").is_some_and(dns_label)
}

pub fn credentials(text: &str) -> Option<(&str, &str)> {
    let (email, key) = text.split_once(':')?;
    let (user, domain) = email.split_once('@')?;
    (!user.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && email.len() <= 254
        && (1..=512).contains(&key.len())
        && !key.contains(':')
        && text.bytes().all(|c| c.is_ascii_graphic()))
    .then_some((email, key))
}

pub struct Scope {
    pub project: u64,
    pub suite: u64,
    pub original: u64,
    pub retest: u64,
}

pub fn scope(resource: &str) -> Option<Scope> {
    let mut parts = resource.split('/');
    let mut next = || parts.next().filter(|s| positive_id(s))?.parse().ok();
    let scope = Scope {
        project: next()?,
        suite: next()?,
        original: next()?,
        retest: next()?,
    };
    (scope.original != scope.retest && parts.next().is_none()).then_some(scope)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Comparison {
    pub reader: u64,
    pub original_tester: u64,
    pub retest_tester: u64,
    pub original_build: String,
    pub fixed_build: String,
    pub defect: String,
    pub cases: Vec<u64>,
    pub config_ids: Vec<u64>,
}

impl Comparison {
    pub fn parse(value: &Value) -> Option<Self> {
        let c: Self = serde_json::from_value(value.clone()).ok()?;
        let sorted = |v: &[u64]| v.iter().all(|n| *n > 0) && v.windows(2).all(|w| w[0] < w[1]);
        (c.reader > 0
            && c.original_tester > 0
            && c.retest_tester > 0
            && c.original_tester != c.retest_tester
            && c.reader != c.original_tester
            && c.reader != c.retest_tester
            && valid_id(&c.original_build)
            && valid_id(&c.fixed_build)
            && !c.original_build.eq_ignore_ascii_case(&c.fixed_build)
            && valid_id(&c.defect)
            && (1..=50).contains(&c.cases.len())
            && sorted(&c.cases)
            && c.config_ids.len() <= 16
            && sorted(&c.config_ids))
        .then_some(c)
    }
}

pub fn valid_grant(grant: &Grant) -> bool {
    !grant.include_children
        && grant.capability == "qa.retest.record"
        && scope(&grant.resource).is_some()
        && grant.arguments.len() == 1
        && grant.arguments.get("comparison").is_some_and(
            |values| matches!(values.as_slice(), [v] if Comparison::parse(v).is_some()),
        )
}

pub(super) fn valid_effect(effect: &Effect) -> bool {
    effect.capability == "qa.retest.record"
        && scope(&effect.target.resource).is_some()
        && effect.arguments.len() == 1
        && effect
            .arguments
            .get("comparison")
            .and_then(Comparison::parse)
            .is_some()
}
