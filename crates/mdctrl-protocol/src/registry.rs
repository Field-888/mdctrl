//! Primitive descriptors, typed primitives and the catalog.

use std::collections::BTreeMap;
use std::hash::Hash;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::base::{Access, Execution, PrimitiveKind, Principal, ProtocolVersion};
use crate::error::{LimitKind, Validate, ValidationError, always_valid};
use crate::ids::{CapabilityId, ErrorCode, EventTopic, PrimitiveId};

pub use crate::ids::PayloadType;

/// Approval required before a primitive runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicy {
    /// No approval.
    None,
    /// The user must approve the call.
    UserApproval,
}

/// Ownership required of the caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipPolicy {
    /// No ownership.
    None,
    /// The caller must own the proposal.
    ProposalOwner,
    /// The caller must own the run.
    RunOwner,
}

/// Declared access rules. Enforcement belongs to the server.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Policy {
    /// Subjects allowed to call the primitive.
    pub principals: Vec<Principal>,
    /// Capabilities the session must hold.
    pub capabilities: Vec<CapabilityId>,
    /// Required approval.
    pub approval: ApprovalPolicy,
    /// Required ownership.
    pub ownership: OwnershipPolicy,
}

/// Deprecation notice. A deprecated primitive stays callable.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Deprecation {
    /// First version that marks the primitive as deprecated.
    pub since: ProtocolVersion,
    /// Primitive to use instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<PrimitiveId>,
    /// English explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Public description of a primitive.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PrimitiveDescriptor {
    /// Unique identifier.
    pub id: PrimitiveId,
    /// Control or service.
    pub kind: PrimitiveKind,
    /// Effect on state. Present exactly for service primitives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<Access>,
    /// How the result is delivered.
    pub execution: Execution,
    /// Request type name, omitted for empty requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<PayloadType>,
    /// Reply type name, omitted for empty replies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<PayloadType>,
    /// Codes the primitive may return.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ErrorCode>,
    /// Topics related to the primitive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<EventTopic>,
    /// Declared access rules.
    pub policy: Policy,
    /// Limits that apply to the primitive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<LimitKind>,
    /// Version that introduced the primitive.
    pub since: ProtocolVersion,
    /// Deprecation notice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<Deprecation>,
}

always_valid!(Policy, Deprecation);

impl PrimitiveDescriptor {
    /// Checks the rules that do not depend on a registry.
    pub fn validate(&self) -> Result<(), ValidationError> {
        let fail = |rule: &str| Err(ValidationError::invalid(format!("{}: {rule}", self.id)));
        match self.kind {
            PrimitiveKind::Control => {
                if !self.id.is_control() {
                    return fail("control primitives belong to the runtime namespace");
                }
                if self.access.is_some() {
                    return fail("control primitives have no access");
                }
                if self.execution == Execution::Job {
                    return fail("control primitives cannot be jobs");
                }
            }
            PrimitiveKind::Service => {
                if self.id.is_control() {
                    return fail("service primitives must not use the runtime namespace");
                }
                if self.access.is_none() {
                    return fail("service primitives must declare access");
                }
                if self.policy.principals.is_empty() {
                    return fail("service primitives must allow a principal");
                }
            }
        }
        if has_duplicates(&self.errors)
            || has_duplicates(&self.events)
            || has_duplicates(&self.limits)
            || has_duplicates(&self.policy.principals)
            || has_duplicates(&self.policy.capabilities)
        {
            return fail("descriptor lists must not contain duplicates");
        }
        Ok(())
    }
}

impl Validate for PrimitiveDescriptor {
    fn validate(&self) -> Result<(), ValidationError> {
        PrimitiveDescriptor::validate(self)
    }
}

fn has_duplicates<T: Eq + Hash>(items: &[T]) -> bool {
    let mut seen = std::collections::HashSet::new();
    !items.iter().all(|item| seen.insert(item))
}

/// Compile-time source of a built-in descriptor.
pub(crate) struct DescriptorSpec {
    pub id: PrimitiveId,
    pub access: Option<Access>,
    pub execution: Execution,
    pub input: Option<PayloadType>,
    pub output: Option<PayloadType>,
    pub errors: &'static [ErrorCode],
    pub events: &'static [EventTopic],
    pub limits: &'static [LimitKind],
}

impl DescriptorSpec {
    pub(crate) fn build(self) -> PrimitiveDescriptor {
        let kind = if self.id.is_control() {
            PrimitiveKind::Control
        } else {
            PrimitiveKind::Service
        };
        PrimitiveDescriptor {
            id: self.id,
            kind,
            access: self.access,
            execution: self.execution,
            input: self.input,
            output: self.output,
            errors: self.errors.to_vec(),
            events: self.events.to_vec(),
            policy: Policy {
                principals: vec![Principal::User],
                capabilities: Vec::new(),
                approval: ApprovalPolicy::None,
                ownership: OwnershipPolicy::None,
            },
            limits: self.limits.to_vec(),
            since: ProtocolVersion::CURRENT,
            deprecated: None,
        }
    }
}

/// Declares marker types for built-in primitives and the module's `descriptors` function.
macro_rules! primitives {
    ($($(#[$meta:meta])* $name:ident($request:ty => $reply:ty) = $spec:expr;)+) => {
        $(
            $(#[$meta])*
            #[derive(Clone, Copy, Debug)]
            pub struct $name;

            impl $crate::registry::Primitive for $name {
                type Request = $request;
                type Reply = $reply;

                fn descriptor() -> &'static $crate::registry::PrimitiveDescriptor {
                    const SPEC: $crate::registry::DescriptorSpec = $spec;
                    static DESCRIPTOR: std::sync::LazyLock<
                        $crate::registry::PrimitiveDescriptor,
                    > = std::sync::LazyLock::new(|| SPEC.build());
                    &DESCRIPTOR
                }
            }
        )+

        /// Descriptors declared by this module.
        pub fn descriptors() -> &'static [&'static $crate::registry::PrimitiveDescriptor] {
            static ALL: std::sync::LazyLock<
                Vec<&'static $crate::registry::PrimitiveDescriptor>,
            > = std::sync::LazyLock::new(|| {
                vec![$(<$name as $crate::registry::Primitive>::descriptor()),+]
            });
            &ALL
        }
    };
}

pub(crate) use primitives;

/// Connects a primitive to its payload types and descriptor.
pub trait Primitive {
    /// Request payload.
    type Request: Serialize + DeserializeOwned + Validate + 'static;
    /// Reply payload.
    type Reply: Serialize + DeserializeOwned + Validate + 'static;

    /// Returns the static descriptor.
    fn descriptor() -> &'static PrimitiveDescriptor;
}

/// A primitive that continues as a job after its reply.
pub trait JobPrimitive: Primitive {
    /// Payload of [`JobInfo::result`](crate::runtime::JobInfo::result).
    type Result: Serialize + DeserializeOwned + Validate + 'static;
}

/// Ordered catalog of the primitives a server offers.
#[derive(Clone, Debug, Default)]
pub struct PrimitiveRegistry {
    entries: BTreeMap<PrimitiveId, PrimitiveDescriptor>,
}

impl PrimitiveRegistry {
    /// Creates an empty catalog.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a valid descriptor with an unused identifier.
    pub fn register(&mut self, descriptor: PrimitiveDescriptor) -> Result<(), ValidationError> {
        descriptor.validate()?;
        if self.entries.contains_key(&descriptor.id) {
            return Err(ValidationError::invalid(format!(
                "primitive is already registered: {}",
                descriptor.id
            )));
        }
        self.entries.insert(descriptor.id.clone(), descriptor);
        Ok(())
    }

    /// Removes a descriptor.
    pub fn unregister(&mut self, id: &PrimitiveId) -> Option<PrimitiveDescriptor> {
        self.entries.remove(id)
    }

    /// Looks up a descriptor.
    pub fn get(&self, id: &PrimitiveId) -> Option<&PrimitiveDescriptor> {
        self.entries.get(id)
    }

    /// Iterates in identifier order.
    pub fn descriptors(&self) -> impl Iterator<Item = &PrimitiveDescriptor> + '_ {
        self.entries.values()
    }

    /// Clones the descriptors in identifier order.
    pub fn catalog(&self) -> Vec<PrimitiveDescriptor> {
        self.entries.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::{Access, Execution, PrimitiveKind, Principal, ProtocolVersion};

    fn descriptor(id: &str, kind: PrimitiveKind, access: Option<Access>) -> PrimitiveDescriptor {
        PrimitiveDescriptor {
            id: PrimitiveId::new(id).unwrap(),
            kind,
            access,
            execution: Execution::Unary,
            input: None,
            output: None,
            errors: Vec::new(),
            events: Vec::new(),
            policy: Policy {
                principals: vec![Principal::User],
                capabilities: Vec::new(),
                approval: ApprovalPolicy::None,
                ownership: OwnershipPolicy::None,
            },
            limits: Vec::new(),
            since: ProtocolVersion::CURRENT,
            deprecated: None,
        }
    }

    fn service(id: &str) -> PrimitiveDescriptor {
        descriptor(id, PrimitiveKind::Service, Some(Access::Read))
    }

    fn control(id: &str) -> PrimitiveDescriptor {
        descriptor(id, PrimitiveKind::Control, None)
    }

    #[test]
    fn descriptor_validation_enforces_namespace_access_and_policies() {
        assert!(service("document.view").validate().is_ok());
        assert!(control("runtime.ping").validate().is_ok());

        let mut invalid = control("document.view");
        assert!(invalid.validate().is_err());
        invalid = service("runtime.ping");
        assert!(invalid.validate().is_err());
        invalid = service("document.view");
        invalid.access = None;
        assert!(invalid.validate().is_err());
        invalid = control("runtime.ping");
        invalid.access = Some(Access::Read);
        assert!(invalid.validate().is_err());
        invalid = control("runtime.ping");
        invalid.execution = Execution::Job;
        assert!(invalid.validate().is_err());
        invalid = service("document.view");
        invalid.policy.principals.clear();
        assert!(invalid.validate().is_err());
        invalid = service("document.view");
        invalid
            .policy
            .capabilities
            .push(CapabilityId::new("workspace.read").unwrap());
        invalid
            .policy
            .capabilities
            .push(CapabilityId::new("workspace.read").unwrap());
        assert!(invalid.validate().is_err());
        invalid = service("document.view");
        invalid.errors.push(crate::base::error::INVALID_MESSAGE);
        invalid.errors.push(crate::base::error::INVALID_MESSAGE);
        assert!(invalid.validate().is_err());
        invalid = service("document.view");
        invalid
            .events
            .push(EventTopic::new("document.changed").unwrap());
        invalid
            .events
            .push(EventTopic::new("document.changed").unwrap());
        assert!(invalid.validate().is_err());
        invalid = service("document.view");
        invalid.limits.push(LimitKind::ViewLines);
        invalid.limits.push(LimitKind::ViewLines);
        assert!(invalid.validate().is_err());
        invalid = service("document.view");
        invalid.policy.principals.push(Principal::User);
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn registry_registers_orders_and_removes_descriptors() {
        let mut registry = PrimitiveRegistry::new();
        assert_eq!(registry.descriptors().count(), 0);
        registry.register(service("document.view")).unwrap();
        registry.register(service("document.list")).unwrap();
        registry.register(control("runtime.ping")).unwrap();
        let ids: Vec<_> = registry
            .descriptors()
            .map(|descriptor| descriptor.id.as_ref())
            .collect();
        assert_eq!(ids, ["document.list", "document.view", "runtime.ping"]);
        assert_eq!(registry.catalog().len(), 3);
        assert!(
            registry
                .get(&PrimitiveId::new("document.list").unwrap())
                .is_some()
        );
        assert!(registry.register(service("document.list")).is_err());
        let before = registry.catalog().len();
        assert!(registry.register(service("runtime.ping")).is_err());
        assert_eq!(registry.catalog().len(), before);
        assert!(
            registry
                .unregister(&PrimitiveId::new("document.list").unwrap())
                .is_some()
        );
        assert!(
            registry
                .unregister(&PrimitiveId::new("document.list").unwrap())
                .is_none()
        );
        assert_eq!(registry.catalog().len(), 2);
    }
}
