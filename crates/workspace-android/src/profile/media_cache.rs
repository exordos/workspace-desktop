//! Подключает оценку и очистку скачанных вложений текущего входа к Android.

use workspace_core::{
    context::SessionGeneration, messenger::files::OpenMediaError, storage::media::MediaFilter,
};

use super::WorkspaceProfile;
use crate::{
    sections::{SectionReadError, SectionWriteError},
    session::OwnerContext,
};

/// Размер скачанных вложений и уже отозванных копий текущего входа.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ProfileMediaCacheEstimate {
    pub selected_bytes: u64, // Размер видимых копий до очистки.
    pub pending_bytes: u64,  // Размер отозванных копий, которые ещё занимают место.
}

/// Фактический результат очистки скачанных вложений текущего входа.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ProfileMediaCacheResult {
    pub freed_bytes: u64,   // Размер физических копий, освобождённых этой командой.
    pub pending_bytes: u64, // Размер копий, ожидающих освобождения.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Считает объём кэша для точного владельца и действующего поколения.
    pub async fn estimate_profile_media_cache(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<ProfileMediaCacheEstimate, SectionReadError> {
        let sync = self.services()?.sync.clone();
        let estimate = tokio::task::spawn_blocking(move || {
            sync.estimate_media(
                &owner.into(),
                SessionGeneration(generation),
                &MediaFilter::All,
            )
        })
        .await
        .map_err(|_| SectionReadError::Unavailable)?
        .map_err(cache_problem)?;
        self.services()?;
        Ok(ProfileMediaCacheEstimate {
            selected_bytes: estimate.selected_bytes,
            pending_bytes: estimate.pending_bytes,
        })
    }

    /// Отзывает копии только этого входа и сообщает, сколько байтов удалось освободить.
    pub async fn clear_profile_media_cache(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<ProfileMediaCacheResult, SectionWriteError> {
        let sync = self.services()?.sync.clone();
        let result = tokio::task::spawn_blocking(move || {
            sync.clear_media(
                &owner.into(),
                SessionGeneration(generation),
                &MediaFilter::All,
            )
        })
        .await
        .map_err(|_| SectionWriteError::Unavailable)?
        .map_err(cache_problem)?;
        self.services()?;
        Ok(ProfileMediaCacheResult {
            freed_bytes: result.freed_bytes,
            pending_bytes: result.pending_bytes,
        })
    }
}

/// Сохраняет отказ устаревшего поколения, а детали диска оставляет внутри Core.
fn cache_problem(error: OpenMediaError) -> SectionReadError {
    match error {
        OpenMediaError::Session(error) => error.into(),
        _ => SectionReadError::Unavailable,
    }
}
