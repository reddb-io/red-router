//! The adopted Qoder China login of a connection (legacy
//! `credentials.providerSpecificData` read by `QoderCnExecutor.execute`): the
//! user and machine ids its COSY signature carries, read from the encrypted
//! `{"qoderCn": {…}}` session when a request is routed to it.
use super::*;

impl ControlPlane {
    /// The CN login of a `qoder-cn` connection; an unreadable session reads
    /// as an empty one (the request then asks for a new login).
    pub(crate) async fn qoder_cn_account(&self, provider_id: &str) -> crate::qoder_cn::Account {
        let Ok(records) = self.0.database.provider_sessions().await else {
            return crate::qoder_cn::Account::default();
        };
        let Some(record) = records
            .into_iter()
            .find(|record| record.provider_id == provider_id && record.provider == "qoder-cn")
        else {
            return crate::qoder_cn::Account::default();
        };
        let aad = format!("{}:oauth-session", record.provider_id);
        let Ok(metadata) = decrypt_async(
            &record.session_ciphertext,
            &aad,
            self.0.encryption_key.as_str(),
        )
        .await
        else {
            return crate::qoder_cn::Account::default();
        };
        let session: serde_json::Value =
            serde_json::from_str(metadata.as_str()).unwrap_or_default();
        crate::qoder_cn::Account::from_session(&session)
    }
}
