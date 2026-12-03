//! Координирует загрузки медиа одного профиля. Каталоги и вложения используют отдельные ключи.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::{SystemTime, UNIX_EPOCH},
};

use uuid::Uuid;

use crate::{
    context::{OwnerContext, SessionGeneration},
    storage::media::{MediaKey, MediaNamespace},
};

/// Разводит параллельные передачи вложений и элементов каталога с тем же UUID.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) enum MediaLoadKey {
    Attachment(MediaKey), // Файл из доступного сообщения и вариант его копии.
    Catalog(MediaNamespace, Uuid), // Каталог и UUID его элемента.
}

/// Ключ работающей загрузки в памяти одного профиля.
type LoadKey = (OwnerContext, SessionGeneration, MediaLoadKey);

/// Общая точка ожидания для одновременных открытий одного варианта.
type LoadGate = tokio::sync::Mutex<()>;

/// Позволяет одной загрузке наполнить кэш для всех потребителей текущего входа.
#[derive(Default)]
pub(crate) struct MediaLoads {
    gates: Mutex<HashMap<LoadKey, Weak<LoadGate>>>, // Передачи, которые ещё выполняются или ожидают.
}

impl MediaLoads {
    /// Возвращает общий мьютекс загрузки, пока запрос или ожидающие потребители им пользуются.
    pub(super) fn gate(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        key: MediaLoadKey,
    ) -> Arc<LoadGate> {
        let mut gates = self.gates.lock().unwrap_or_else(|error| error.into_inner());
        let key = (owner.clone(), generation, key);
        if let Some(gate) = gates.get(&key).and_then(Weak::upgrade) {
            return gate;
        }
        gates.retain(|_, gate| gate.strong_count() != 0);
        let gate = Arc::new(LoadGate::default());
        gates.insert(key, Arc::downgrade(&gate));
        gate
    }
}

/// Возвращает время обращения в секундах для порядка вытеснения копий.
pub(super) fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |value| value.as_secs())
}
