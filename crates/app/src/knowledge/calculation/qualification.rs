//! Local, opt-in qualification observations. No payload, user or source fields.
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{net::SocketAddr, os::unix::net::UnixDatagram, path::Path, sync::Arc};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct Observer(Arc<UnixDatagram>);

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Route {
    Formula,
    DatedComparison,
    Periods,
    Operands,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reason {
    MeterError,
    ProviderUnavailable,
    MissingBody,
    Truncated,
    ToolRequest,
    InvalidEnvelope,
    InvalidObject,
    FormulaShape,
    PeriodShape,
    OperandShape,
    ExpressionSyntax,
    UnknownFunction,
    UnknownOperand,
    InvalidStep,
    StepLimit,
    OutputPosition,
    RateArgument,
    InvalidOutputUnit,
    Declined,
    UnsupportedMovement,
    ReversedPeriods,
    WrongPeriods,
    WrongRoles,
    FinancialEvidence,
    Aggregate,
    MissingSignedReport,
    ReportedOperands,
    Projection,
    PointComparison,
    RateScale,
    IncompatibleUnits,
    Share,
    SignedOperation,
    ComparisonBasis,
    MonetaryBasis,
    DisplayUnit,
    AnnualInterval,
    AuthorityRecheck,
    PreviewRejected,
    Previewed,
}

impl Reason {
    // These are well-formed selections that the original path lowered to
    // empty steps. They count as successful calls, not malformed replies.
    pub(super) fn selection_refusal(self) -> bool {
        matches!(
            self,
            Self::Declined
                | Self::UnsupportedMovement
                | Self::ReversedPeriods
                | Self::WrongPeriods
                | Self::WrongRoles
        )
    }
}

impl Observer {
    #[cfg(target_os = "linux")]
    pub(crate) fn connect(path: &Path, listen: SocketAddr) -> anyhow::Result<Self> {
        use std::{
            fs,
            os::unix::fs::{FileTypeExt, MetadataExt},
        };
        anyhow::ensure!(
            listen.ip().is_loopback() && listen.port() == 0,
            "calculation qualification requires an ephemeral loopback listener"
        );
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("a private observer directory is required"))?;
        let uid = rustix::process::geteuid().as_raw();
        let check = || -> anyhow::Result<_> {
            let dir = fs::symlink_metadata(parent)?;
            let socket = fs::symlink_metadata(path)?;
            anyhow::ensure!(
                path.is_absolute()
                    && fs::canonicalize(parent)? == parent
                    && dir.is_dir()
                    && dir.uid() == uid
                    && dir.mode() & 0o077 == 0
                    && socket.file_type().is_socket()
                    && socket.uid() == uid
                    && socket.mode() & 0o077 == 0
                    && socket.nlink() == 1,
                "a private, operator-owned qualification socket is required"
            );
            Ok((socket.dev(), socket.ino()))
        };
        let identity = check()?;
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        socket.connect(path)?;
        anyhow::ensure!(check()? == identity, "qualification socket changed");
        Ok(Self(Arc::new(socket)))
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn connect(_: &Path, _: SocketAddr) -> anyhow::Result<Self> {
        anyhow::bail!("calculation qualification sockets require Linux")
    }

    pub(super) fn record(&self, request: Uuid, route: Route, reason: Reason) {
        // A caller can join a request it issued without exposing the original
        // identifier. Never interpolate input, model output or error messages.
        let correlation = Sha256::new()
            .chain_update(b"openemployee:calculation:v1\0")
            .chain_update(request.as_bytes())
            .finalize();
        let event = serde_json::json!({"version":1,"request_sha256":hex::encode(correlation),"route":route,"reason":reason});
        // Observation is best effort. A full or closed receiver must never
        // delay a review or cause another model call.
        let _ = self.0.send(event.to_string().as_bytes());
    }
}

#[cfg(all(
    test,
    target_os = "linux",
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
        time::Duration,
    };

    #[test]
    fn private_receiver_only_and_slow_or_replaced_observer_cannot_affect_reviews() {
        let dir = std::env::temp_dir().join(format!(
            "oeq-{}",
            &Uuid::new_v4().simple().to_string()[..12]
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("r");
        let listener = UnixDatagram::bind(&path).unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let local = "127.0.0.1:0".parse().unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o660)).unwrap();
        assert!(Observer::connect(&path, local).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(Observer::connect(&path, local).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        for target in ["0.0.0.0:0", "[::]:0", "127.0.0.1:8080"] {
            assert!(Observer::connect(&path, target.parse().unwrap()).is_err());
        }
        let alias = dir.join("alias");
        symlink(&path, &alias).unwrap();
        assert!(Observer::connect(&alias, local).is_err());
        let observer = Observer::connect(&path, local).unwrap();
        assert_eq!(observer.0.write_timeout().unwrap(), None);
        let id = Uuid::new_v4();
        observer.record(id, Route::Formula, Reason::UnknownOperand);
        let mut data = [0; 256];
        let n = listener.recv(&mut data).unwrap();
        let event: serde_json::Value = serde_json::from_slice(&data[..n]).unwrap();
        assert_eq!(event.as_object().unwrap().len(), 4);
        assert_eq!(event["reason"], "unknown_operand");
        assert_eq!(event["request_sha256"].as_str().unwrap().len(), 64);
        assert!(!event.to_string().contains(&id.to_string()));
        for _ in 0..100 {
            observer.record(id, Route::Periods, Reason::ReversedPeriods);
        }
        drop(listener);
        fs::remove_file(&path).unwrap();
        let replacement = UnixDatagram::bind(&path).unwrap();
        replacement.set_nonblocking(true).unwrap();
        observer.record(id, Route::Formula, Reason::Previewed);
        assert_eq!(
            replacement.recv(&mut data).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(replacement);
        fs::remove_file(alias).unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
