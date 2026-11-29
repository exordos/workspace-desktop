//! Перечитывает видимые данные после серверных событий почты.

use super::*;

impl LiveMail {
    /// Обновляет накопленные снимки, сохраняя текущую папку и читатель, пока они доступны.
    pub(in crate::gpui_client) fn refresh_from_server(
        &mut self,
        directory: bool,
        list: bool,
        drafts: bool,
        recheck_open: bool,
        messages: &HashSet<Uuid>,
        cx: &mut Context<Self>,
    ) {
        if directory {
            self.refresh_folder_snapshot(true, cx);
        } else if list {
            self.refresh_folders(cx);
        }
        if list {
            self.load_list(ListRequest::Refresh, cx);
        }
        if drafts {
            self.refresh_drafts(cx);
        }
        if let Some(id) = self.reading.as_ref().map(|reading| reading.id)
            && (recheck_open || messages.contains(&id))
        {
            self.refresh_open_message(id, true, cx);
        }
    }
}
