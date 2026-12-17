//! Typed identifiers.
//!
//! Every entity is keyed by a UUIDv7 (RFC 9562): 128-bit, k-sortable, 48-bit millisecond
//! prefix plus a random tail. See RECON_SPEC.md §8.2 for why this rather than a custom
//! snowflake.
//!
//! Two rules this module exists to enforce:
//!
//! 1. **IDs are distinct types.** A `SpaceId` cannot be passed where a `ChannelId` is wanted.
//!    The newtypes cost nothing at runtime and catch the single most common class of bug in a
//!    system with this many UUID-keyed tables.
//! 2. **The embedded timestamp is not a clock.** `created_at` is a real column. The time
//!    prefix is an ordering hint only, and this module exposes no accessor for it, so no
//!    caller can come to depend on it.

use std::fmt;

/// Declares a transparent newtype over [`uuid::Uuid`].
macro_rules! define_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[derive(serde::Serialize, serde::Deserialize)]
        #[serde(transparent)]
        pub struct $name(
            // Serialized as a string, always, so no client can lose precision or
            // reformat it. RECON_SPEC.md §8.2.
            #[serde(with = "crate::ids::uuid_as_string")] uuid::Uuid,
        );

        impl $name {
            /// Mints a fresh, time-ordered identifier.
            #[must_use]
            pub fn new() -> Self {
                Self(uuid::Uuid::now_v7())
            }

            /// Wraps an existing UUID, e.g. one read from the database.
            #[must_use]
            pub const fn from_uuid(id: uuid::Uuid) -> Self {
                Self(id)
            }

            #[must_use]
            pub const fn as_uuid(&self) -> &uuid::Uuid {
                &self.0
            }

            #[must_use]
            pub const fn into_uuid(self) -> uuid::Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl std::str::FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Ok(Self(s.parse()?))
            }
        }

        impl From<uuid::Uuid> for $name {
            fn from(id: uuid::Uuid) -> Self {
                Self(id)
            }
        }
    };
}

/// Forces string serialization for UUIDs regardless of the format `uuid`'s own serde impl
/// would choose for a given data format.
mod uuid_as_string {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(id: &uuid::Uuid, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(id)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<uuid::Uuid, D::Error> {
        let raw = std::borrow::Cow::<'de, str>::deserialize(d)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

define_id!(
    /// A login identity. RECON_SPEC.md §8.1.
    AccountId
);
define_id!(
    /// A community. RECON_SPEC.md §8.1.
    SpaceId
);
define_id!(
    /// A conversation container: room, thread, or chat. RECON_SPEC.md §8.6 D2.
    ChannelId
);
define_id!(
    /// A collapsible group of rooms. RECON_SPEC.md §8.1.
    ShelfId
);
define_id!(
    /// A message. RECON_SPEC.md §8.1.
    PostId
);
define_id!(
    /// A named capability grant within a space. RECON_SPEC.md §8.1.
    RoleId
);
define_id!(
    /// An uploaded file. RECON_SPEC.md §8.3.
    AssetId
);
define_id!(
    /// A refresh-token session. RECON_SPEC.md §12.1.
    SessionId
);
define_id!(
    /// A client-supplied write-deduplication key. RECON_SPEC.md §13.4.
    IdemKey
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_time_ordered() {
        // UUIDv7 is k-sortable: later mints compare greater. This is what makes an ID usable
        // as a coarse pagination key; `seq` (§8.2) is what makes ordering exact.
        let mut prev = AccountId::new();
        for _ in 0..1_000 {
            let next = AccountId::new();
            assert!(
                next > prev,
                "v7 ids must be non-decreasing: {prev} then {next}"
            );
            prev = next;
        }
    }

    #[test]
    fn ids_serialize_as_strings() {
        let id = SpaceId::new();
        let json = serde_json::to_string(&id).expect("serialize");
        assert!(json.starts_with('"') && json.ends_with('"'), "got {json}");
        let back: SpaceId = serde_json::from_str(&json).expect("round-trip");
        assert_eq!(id, back);
    }

    #[test]
    fn ids_reject_non_uuid() {
        assert!("not-a-uuid".parse::<PostId>().is_err());
    }
}
