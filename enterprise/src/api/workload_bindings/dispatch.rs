//! The ordinary executor reaches this guard before static credential lookup.
//! A missing client can never downgrade a formerly managed employee.
use super::{
    Official,
    broker::{Broker, Challenge, Target, Trust},
};
use ed25519_dalek::Signature;
use openemployee::{ChannelRead, ChannelReader};
use openemployee_domain::presets::Preset;
use openemployee_store::{Lease, LivePermit, Store};
use std::{pin::Pin, sync::Arc};
use uuid::Uuid;

pub(super) type Reply<'a, T> = Pin<Box<dyn Future<Output = Option<T>> + Send + 'a>>;

pub(super) struct Channel {
    pub team: Uuid,
    pub id: String,
    pub display_name: String,
}

/// A trusted adapter keeps all external identity material to itself. The
/// transaction identifier joins the signed grant to just this channel read.
pub(super) trait EntraClient: Send + Sync {
    fn trust(&self, registration: Uuid, generation: i64) -> Option<Trust>;
    fn exchange(&self, challenge: Challenge) -> Reply<'_, Signature>;
    fn channel<'a>(&'a self, attempt: Uuid, team: Uuid, channel: &'a str) -> Reply<'a, Channel>;
}

#[derive(Default)]
pub(crate) struct Reader {
    pub(super) service: Option<(Official, Arc<dyn EntraClient>)>,
}

impl ChannelReader for Reader {
    fn still_unmanaged<'a>(
        &'a self,
        store: &'a Store,
        lease: &'a Lease,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            sqlx::query_scalar(
                "SELECT NOT EXISTS(SELECT FROM oe_workload_bindings WHERE seat_id=$1)",
            )
            .bind(lease.seat_id())
            .fetch_one(store.postgres())
            .await
            .unwrap_or(false)
        })
    }

    fn read<'a>(
        &'a self,
        store: &'a Store,
        lease: &'a Lease,
        permit: &'a LivePermit,
    ) -> Pin<Box<dyn Future<Output = ChannelRead> + Send + 'a>> {
        Box::pin(async move {
            self.lookup(store, lease, permit)
                .await
                .unwrap_or(ChannelRead::Held)
        })
    }
}

#[derive(sqlx::FromRow)]
struct Registration {
    id: Uuid,
    principal_id: Uuid,
    current: bool,
    generation: Option<i64>,
}

impl Reader {
    async fn lookup(
        &self,
        store: &Store,
        lease: &Lease,
        permit: &LivePermit,
    ) -> Option<ChannelRead> {
        let rows: Vec<Registration> = sqlx::query_as(
            "SELECT b.id,s.principal_id,b.withdrawn_at IS NULL AS current,e.generation
             FROM oe_workload_bindings b JOIN seats s ON s.id=b.seat_id
             LEFT JOIN oe_workload_enrollments e ON e.registration_id=b.id AND e.retired_at IS NULL
             WHERE b.seat_id=$1 ORDER BY (b.withdrawn_at IS NULL) DESC LIMIT 2",
        )
        .bind(lease.seat_id())
        .fetch_all(store.postgres())
        .await
        .ok()?;
        let Some(registration) = rows.first() else {
            return Some(ChannelRead::Unmanaged);
        };
        let (site, client) = self.service.as_ref()?;
        let con = permit.connection();
        let effect = permit.effect();
        if !registration.current
            || rows.get(1).is_some_and(|other| other.current)
            || con.provider != "teams"
            || Some(con.endpoint.as_str()) != Preset::Teams.default_endpoint()
            || *con.operation != Preset::Teams.operations()[0]
            || !effect.arguments.is_empty()
            || con.credential(None).is_err()
        {
            return None;
        }
        let generation = registration.generation?;
        let (team, channel) = effect.target.resource.split_once('/')?;
        let team = Uuid::parse_str(team).ok()?;
        let target = Target {
            seat: lease.seat_id(),
            principal: registration.principal_id,
            capability: effect.capability.clone(),
            connection: effect.target.connection,
            resource: effect.target.resource.clone(),
        };
        let trust = client.trust(registration.id, generation)?;
        let broker = Broker { site };
        store.recheck_record(lease, permit).await.ok()?;
        let proof = broker
            .issue(
                registration.id,
                generation,
                permit.id(),
                target.clone(),
                &trust,
                |challenge| client.exchange(challenge),
            )
            .await
            .ok()?;
        store.recheck_record(lease, permit).await.ok()?;
        let sent = broker.consume(proof, &target).await.ok()?;
        let result = client.channel(permit.id(), team, channel).await?;
        if result.team != team || result.id != channel {
            return None;
        }
        store.recheck_record(lease, permit).await.ok()?;
        broker.returned(sent).await.ok()?;
        Some(ChannelRead::Found {
            team: team.to_string(),
            channel: result.id,
            display_name: result.display_name,
        })
    }
}
