//! Общие примитивы клиента GPUI. Здесь находятся тема, иконки, элементы управления
//! и представление чатов. Компоненты получают данные и действия от экрана.

pub mod animation;
pub mod checkbox;
mod content;
mod controls;
mod conversation_notice;
mod date_time;
mod dialog_card;
mod emoji_picker;
mod filter_group;
mod focus;
mod icons;
mod message_metadata;
mod person_row;
pub mod poll;
pub(super) mod popup;
mod quote;
pub mod resizable_panel;
mod text_input;
mod theme;
mod toast;
mod top_bar;

#[cfg(all(test, feature = "gpui-test"))]
mod tests;

pub use content::{
    Avatar, AvatarPresence, AvatarSize, BadgeTone, ChatRow, ChatRowPreview, DeliveryMark,
    MessageBubble, mention_badge, unread_badge,
};
pub(in crate::gpui_client) use content::{
    BubbleContent, calendar_date_label, profile_joined_date, with_message_tail,
};
pub use controls::{
    Button, ButtonAppearance, ButtonProgress, FieldAppearance, download_progress_ring, field,
};
pub(in crate::gpui_client) use controls::{
    activate, activate_click, click_is_stationary, rounded_surface_corners, sidebar_item,
    switch_indicator,
};
pub use conversation_notice::ConversationNotice;
pub use date_time::{
    DatePicker, DatePickerChanged, DateTimePicker, DateTimePickerChanged, PickerMode,
    PickerOptions, TimePicker, TimePickerChanged, TimePrecision,
};
pub use dialog_card::dialog_card;
pub(super) use emoji_picker::EmojiUsage;
pub use emoji_picker::{EmojiPicker, EmojiSelection};
pub use filter_group::{FilterGroup, filter_button};
pub use focus::track_focus_input;
pub use icons::{Icon, IconWeight, SEARCH_ICON_SIZE, WorkspaceAssets};
pub(in crate::gpui_client) use message_metadata::MessageMetadataSize;
pub use person_row::PersonRow;
pub use quote::{QuoteSurface, quote_frame, quote_preview};
pub(in crate::gpui_client) use quote::{
    quote_body_text, quote_frame_heading, quote_frame_with_header, reply_quote_frame,
};
pub(crate) use text_input::{TextInput, TextInputChanged, TextInputSubmitted};
pub(super) use theme::{CONTROL_BORDER, MESSAGE_BUBBLE_MAX_WIDTH, PANEL_RADIUS, SURFACE_RADIUS};
pub use theme::{Palette, TextRole, ThemeMode, label};
pub(in crate::gpui_client) use theme::{
    ellipsized_label, ellipsized_text, fit_first_text_line, label_width, text_role,
};
pub use toast::{
    NotificationKey, NotificationSpec, NotificationTone, Toast, ToastAction, ToastHost,
    ToastPosition,
};
pub use top_bar::{
    TopBar, TopBarAccount, TopBarAction, TopBarNotification, TopBarNotificationAction,
    TopBarSection, TopBarSelection,
};

mod window_banner;
pub use window_banner::window_banner;
