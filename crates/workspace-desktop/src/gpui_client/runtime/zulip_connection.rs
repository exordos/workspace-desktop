//! Выполняет запись подключения Zulip в фоне, даже если исходный диалог уже закрыт.

use workspace_core::messenger::external_accounts::{
    ConnectZulip, ZulipConnectError, ZulipConnectReceipt,
};

use super::{AccountSession, RequestError, RuntimeClient};

impl RuntimeClient {
    /// Отменяет ещё не начатую команду. После начала Core сохраняет и сверяет её исход.
    pub(in crate::gpui_client) async fn connect_zulip(
        &self,
        session: AccountSession,
        input: ConnectZulip,
    ) -> Result<Result<ZulipConnectReceipt, ZulipConnectError>, RequestError> {
        let reply = self.enqueue(move |services, reply| async move {
            if reply.is_closed() {
                return;
            }
            let result = services
                .messenger
                .connect_zulip(&services.sync, &session.owner, session.generation, input)
                .await;
            let _ = reply.send(result);
        })?;
        reply.await.map_err(|_| RequestError::Stopped)
    }
}
