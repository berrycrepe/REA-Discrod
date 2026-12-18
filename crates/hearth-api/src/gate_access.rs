//! `hearth-gate`'s authorization hook, implemented with this crate's resolver bridge.
//!
//! The gateway asks; this answers. Keeping the implementation here rather than in
//! `hearth-gate` means §12.3 is evaluated by exactly one code path for both REST and the
//! socket — a second copy would drift, and the one that drifted would be the one nobody
//! reads.

use hearth_domain::caps::Caps;
use hearth_domain::ids::{AccountId, ChannelId, SpaceId};
use hearth_gate::{GateClaims, StreamAccess, TokenRejected};
use hearth_proto::frame::{StreamName, StreamRef};

use crate::state::AppState;

/// Adapts [`AppState`] to the gateway's needs.
#[derive(Clone)]
pub struct GateAccess {
    state: AppState,
}

impl GateAccess {
    #[must_use]
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    /// Whether one stream may be delivered to this account.
    async fn may_receive(&self, account_id: AccountId, stream: StreamRef) -> bool {
        match stream.stream {
            // A channel stream requires the capability to read the channel, resolved exactly
            // as a REST read would resolve it.
            StreamName::Channel => {
                let channel_id = ChannelId::from_uuid(stream.id);
                match crate::access::channel_access(&self.state, channel_id, account_id).await {
                    Ok(access) => access.caps.contains(Caps::CH_VIEW),
                    Err(_) => false,
                }
            }
            // A space stream carries membership, roles and room changes: membership is the
            // bar, which `space_caps` already enforces by refusing non-members.
            StreamName::Space => {
                crate::access::space_caps(&self.state, SpaceId::from_uuid(stream.id), account_id)
                    .await
                    .is_ok()
            }
            // An account stream is only ever your own. There is no capability that grants
            // access to someone else's cursors, chat list or session events.
            StreamName::Account => stream.id == account_id.into_uuid(),
        }
    }
}

impl std::fmt::Debug for GateAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GateAccess")
    }
}

impl StreamAccess for GateAccess {
    fn authorized_streams<'a>(
        &'a self,
        account_id: uuid::Uuid,
        requested: &'a [StreamRef],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<StreamRef>> + Send + 'a>> {
        Box::pin(async move {
            let account_id = AccountId::from_uuid(account_id);
            let mut allowed = Vec::with_capacity(requested.len());
            for stream in requested {
                if self.may_receive(account_id, *stream).await {
                    allowed.push(*stream);
                }
            }
            // Every account is implicitly subscribed to its own stream, whether it asked or
            // not: session revocations and chat-list changes have to reach it, and a client
            // that forgot to subscribe would silently miss them.
            let own = StreamRef {
                stream: StreamName::Account,
                id: account_id.into_uuid(),
            };
            if !allowed.contains(&own) {
                allowed.push(own);
            }
            allowed
        })
    }

    fn chats_for<'a>(
        &'a self,
        account_id: uuid::Uuid,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<uuid::Uuid>> + Send + 'a>> {
        Box::pin(async move {
            match hearth_store::channel::list_chats(
                &self.state.db,
                AccountId::from_uuid(account_id),
            )
            .await
            {
                Ok(chats) => chats.into_iter().map(|c| c.id.into_uuid()).collect(),
                Err(err) => {
                    tracing::warn!(error = %err, "chat list for READY failed");
                    Vec::new()
                }
            }
        })
    }

    fn cursors_for<'a>(
        &'a self,
        account_id: uuid::Uuid,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Vec<hearth_proto::frame::CursorState>> + Send + 'a>,
    > {
        Box::pin(async move {
            let account = AccountId::from_uuid(account_id);
            let rows = match hearth_store::notify::cursors_for(&self.state.db, account).await {
                Ok(rows) => rows,
                Err(err) => {
                    tracing::warn!(error = %err, "cursor list for READY failed");
                    return Vec::new();
                }
            };
            // §12.6 rule 8: a cursor for a channel this account can no longer view is
            // omitted. Resolved through the same path a REST read uses, so the socket and
            // `GET /v1/me/cursors` cannot disagree about what exists.
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                if crate::access::channel_access(&self.state, row.channel_id, account)
                    .await
                    .is_ok()
                {
                    out.push(hearth_proto::frame::CursorState {
                        channel_id: row.channel_id.into_uuid(),
                        read_seq: row.read_seq,
                        mention_count: row.mention_count,
                    });
                }
            }
            out
        })
    }

    fn spaces_for<'a>(
        &'a self,
        account_id: uuid::Uuid,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<uuid::Uuid>> + Send + 'a>> {
        Box::pin(async move {
            match hearth_store::space::list_my_spaces(
                &self.state.db,
                AccountId::from_uuid(account_id),
            )
            .await
            {
                Ok(spaces) => spaces.into_iter().map(|s| s.id.into_uuid()).collect(),
                Err(err) => {
                    tracing::warn!(error = %err, "space list for READY failed");
                    Vec::new()
                }
            }
        })
    }

    fn verify_token(&self, token: &str) -> Result<GateClaims, TokenRejected> {
        // The same verification the REST extractor performs, including the `typ` check that
        // stops an MFA challenge being presented as an access token.
        let verifying = self.state.keys.verifying_key().map_err(|_| TokenRejected)?;
        let claims = verifying
            .verify(token, &self.state.clock)
            .map_err(|_| TokenRejected)?;
        Ok(GateClaims {
            account_id: claims.sub.into_uuid(),
        })
    }
}
