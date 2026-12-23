//! Authorization before dispatch. Path checks belong to the services.

use std::collections::BTreeSet;
use std::sync::Arc;

use mdctrl_protocol::{
    ApprovalPolicy, CapabilityId, ClientKind, OwnershipPolicy, PrimitiveDescriptor, PrimitiveId,
    PrimitiveRegistry, Principal, SessionId, WorkspaceId,
};

/// Identity and capabilities of a session. This is the only definition.
#[allow(dead_code, reason = "built and read by the handshake, clients task 2")]
pub(crate) struct SessionContext {
    pub session_id: SessionId,
    pub workspace_id: WorkspaceId,
    pub principal: Principal,
    pub client_kind: ClientKind,
    /// Capabilities the server granted.
    pub server_capabilities: BTreeSet<CapabilityId>,
    /// Capabilities of the client that the server accepted.
    pub client_capabilities: BTreeSet<CapabilityId>,
}

/// Why a primitive may not be called.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "built for active sessions, clients task 2")
)]
pub(crate) enum PolicyError {
    #[error("unsupported primitive: {id}")]
    UnknownPrimitive { id: PrimitiveId },
    #[error("{principal:?} may not call {primitive}")]
    PrincipalDenied {
        principal: Principal,
        primitive: PrimitiveId,
    },
    #[error("{primitive} requires the capability {capability}")]
    CapabilityDenied {
        capability: CapabilityId,
        primitive: PrimitiveId,
    },
    /// Not produced by MVP1 primitives, none of which declares an ownership policy.
    #[error("{primitive} requires ownership")]
    OwnershipDenied { primitive: PrimitiveId },
    /// Not produced by MVP1 primitives, none of which requires approval.
    #[error("{primitive} requires approval")]
    ApprovalDenied { primitive: PrimitiveId },
}

/// Checks sessions against the declared policies.
pub(crate) struct PolicyChecker {
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "read by authorize, clients task 2")
    )]
    registry: Arc<PrimitiveRegistry>,
}

impl PolicyChecker {
    pub(crate) fn new(registry: Arc<PrimitiveRegistry>) -> Self {
        Self { registry }
    }
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "called for active sessions, clients task 2")
)]
impl PolicyChecker {
    /// Allows or denies a call. Approval and ownership are always denied until a later stage
    /// can verify them.
    pub(crate) fn authorize(
        &self,
        session: &SessionContext,
        descriptor: &PrimitiveDescriptor,
    ) -> Result<(), PolicyError> {
        let primitive = || descriptor.id.clone();
        // The registered descriptor decides, so a modified copy cannot widen access.
        let Some(registered) = self.registry.get(&descriptor.id) else {
            return Err(PolicyError::UnknownPrimitive { id: primitive() });
        };
        let policy = &registered.policy;
        if !policy.principals.contains(&session.principal) {
            return Err(PolicyError::PrincipalDenied {
                principal: session.principal,
                primitive: primitive(),
            });
        }
        let missing = policy
            .capabilities
            .iter()
            .find(|capability| !session.server_capabilities.contains(*capability));
        if let Some(capability) = missing {
            return Err(PolicyError::CapabilityDenied {
                capability: capability.clone(),
                primitive: primitive(),
            });
        }
        if policy.approval != ApprovalPolicy::None {
            return Err(PolicyError::ApprovalDenied {
                primitive: primitive(),
            });
        }
        if policy.ownership != OwnershipPolicy::None {
            return Err(PolicyError::OwnershipDenied {
                primitive: primitive(),
            });
        }
        Ok(())
    }

    /// Returns the primitives the session may call, in identifier order.
    pub(crate) fn visible_descriptors<'a>(
        &'a self,
        session: &SessionContext,
    ) -> Vec<&'a PrimitiveDescriptor> {
        self.registry
            .descriptors()
            .filter(|descriptor| self.authorize(session, descriptor).is_ok())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::Primitive;
    use mdctrl_protocol::domain::document::DocumentViewPrimitive;

    use super::*;
    use crate::assembly::{StartupMode, build_catalog};

    fn session(principal: Principal) -> SessionContext {
        SessionContext {
            session_id: SessionId::new("s-1").unwrap(),
            workspace_id: WorkspaceId::new("w-1").unwrap(),
            principal,
            client_kind: ClientKind::Test,
            server_capabilities: BTreeSet::new(),
            client_capabilities: BTreeSet::new(),
        }
    }

    fn checker(mode: StartupMode) -> PolicyChecker {
        PolicyChecker::new(Arc::new(build_catalog(mode).unwrap()))
    }

    #[test]
    fn only_the_user_may_call_mvp1_primitives() {
        let full = checker(StartupMode::Full);
        assert_eq!(
            full.visible_descriptors(&session(Principal::User)).len(),
            21
        );
        for principal in [Principal::Agent, Principal::Plugin, Principal::Mcp] {
            assert!(full.visible_descriptors(&session(principal)).is_empty());
            assert!(matches!(
                full.authorize(&session(principal), DocumentViewPrimitive::descriptor()),
                Err(PolicyError::PrincipalDenied { .. })
            ));
        }
        assert!(matches!(
            checker(StartupMode::Inspect).authorize(
                &session(Principal::User),
                DocumentViewPrimitive::descriptor()
            ),
            Err(PolicyError::UnknownPrimitive { .. })
        ));
    }

    #[test]
    fn capabilities_approval_and_ownership_fail_closed() {
        let check = |change: fn(&mut PrimitiveDescriptor)| {
            let mut descriptor = DocumentViewPrimitive::descriptor().clone();
            change(&mut descriptor);
            let mut registry = PrimitiveRegistry::new();
            registry.register(descriptor).unwrap();
            PolicyChecker::new(Arc::new(registry)).authorize(
                &session(Principal::User),
                DocumentViewPrimitive::descriptor(),
            )
        };
        assert!(matches!(
            check(|item| item.policy.capabilities = vec!["workspace.read".parse().unwrap()]),
            Err(PolicyError::CapabilityDenied { .. })
        ));
        assert!(matches!(
            check(|item| item.policy.approval = ApprovalPolicy::UserApproval),
            Err(PolicyError::ApprovalDenied { .. })
        ));
        assert!(matches!(
            check(|item| item.policy.ownership = OwnershipPolicy::RunOwner),
            Err(PolicyError::OwnershipDenied { .. })
        ));
    }
}
