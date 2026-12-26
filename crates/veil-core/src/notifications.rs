#![forbid(unsafe_code)]

//! OS-independent local notification feed model for VeilX's Notification Center.
//!
//! Pure Win32-native architecture (no MSIX `UserNotificationListener` hack):
//! holds agent completion results, voice assistant feedback, shelf events,
//! system messages, and custom entries in a bounded newest-first store.

use serde::{Deserialize, Serialize};

/// Hard maximum number of notifications retained in [`NotificationStore`].
pub const MAX_NOTIFICATIONS: usize = 50;
/// Maximum UTF-8 character length persisted for notification titles.
pub const MAX_NOTIFICATION_TITLE_CHARS: usize = 72;
/// Maximum UTF-8 character length persisted for notification bodies.
pub const MAX_NOTIFICATION_BODY_CHARS: usize = 180;

/// Visual and semantic category of a local VeilX notification card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationCategory {
    #[default]
    Agent,
    System,
    Voice,
    Shelf,
    Custom,
}

impl NotificationCategory {
    /// Converts the category into its Slint UI icon index.
    pub const fn to_index(self) -> i32 {
        match self {
            Self::Agent => 0,
            Self::System => 1,
            Self::Voice => 2,
            Self::Shelf => 3,
            Self::Custom => 4,
        }
    }

    /// Parses a Turkish or English category string into [`NotificationCategory`].
    pub fn parse_name(raw: &str) -> Self {
        let lower = raw.trim().to_ascii_lowercase();
        match lower.as_str() {
            "agent" | "ajan" | "asistan" | "assistant" | "terminal" => Self::Agent,
            "system" | "sistem" | "bilgi" | "info" => Self::System,
            "voice" | "ses" | "mikrofon" | "mic" => Self::Voice,
            "shelf" | "raf" | "dosya" | "file" => Self::Shelf,
            _ => Self::Custom,
        }
    }

    /// Short Turkish display label.
    pub const fn label_tr(self) -> &'static str {
        match self {
            Self::Agent => "Ajan",
            Self::System => "Sistem",
            Self::Voice => "Ses",
            Self::Shelf => "Raf",
            Self::Custom => "Özel",
        }
    }
}

/// Single notification entry rendered inside the Notifications tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationItem {
    pub id: u64,
    pub title: String,
    pub body: String,
    pub category: NotificationCategory,
    /// Unix epoch timestamp in seconds when the notification was created.
    pub created_at_secs: u64,
    pub read: bool,
}

fn truncate_clean(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Formats a compact Turkish relative age label (`"şimdi"`, `"2 dk"`, `"1 sa"`, `"3 g"`).
pub fn format_notification_age(created_at_secs: u64, now_secs: u64) -> String {
    let elapsed = now_secs.saturating_sub(created_at_secs);
    if elapsed < 45 {
        "şimdi".to_owned()
    } else if elapsed < 3600 {
        let mins = (elapsed / 60).max(1);
        format!("{mins} dk")
    } else if elapsed < 86_400 {
        let hrs = elapsed / 3600;
        format!("{hrs} sa")
    } else {
        let days = elapsed / 86_400;
        format!("{days} g")
    }
}

/// Bounded newest-first in-memory store for VeilX's local Notification Center.
#[derive(Debug, Clone, Default)]
pub struct NotificationStore {
    items: Vec<NotificationItem>,
    next_id: u64,
}

impl NotificationStore {
    /// Creates an empty store starting at notification ID `1`.
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            next_id: 1,
        }
    }

    /// Inserts a new unread notification at the front of the list, capping length to
    /// [`MAX_NOTIFICATIONS`], and returns its unique ID.
    pub fn push(
        &mut self,
        title: impl AsRef<str>,
        body: impl AsRef<str>,
        category: NotificationCategory,
        now_secs: u64,
    ) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);

        let clean_title = {
            let t = truncate_clean(title.as_ref(), MAX_NOTIFICATION_TITLE_CHARS);
            if t.is_empty() {
                category.label_tr().to_owned()
            } else {
                t
            }
        };
        let clean_body = truncate_clean(body.as_ref(), MAX_NOTIFICATION_BODY_CHARS);

        self.items.insert(
            0,
            NotificationItem {
                id,
                title: clean_title,
                body: clean_body,
                category,
                created_at_secs: now_secs,
                read: false,
            },
        );
        self.items.truncate(MAX_NOTIFICATIONS);
        id
    }

    /// Removes the notification matching `id`. Returns `true` when an entry was removed.
    pub fn dismiss(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.id != id);
        self.items.len() != before
    }

    /// Removes all notifications from the store.
    pub fn clear_all(&mut self) {
        self.items.clear();
    }

    /// Marks every stored notification as read. Returns `true` if any item changed.
    pub fn mark_all_read(&mut self) -> bool {
        let mut changed = false;
        for item in &mut self.items {
            if !item.read {
                item.read = true;
                changed = true;
            }
        }
        changed
    }

    /// Counts unread notifications currently stored.
    pub fn unread_count(&self) -> usize {
        self.items.iter().filter(|item| !item.read).count()
    }

    /// Returns stored notifications ordered newest-first.
    pub fn items(&self) -> &[NotificationItem] {
        &self.items
    }

    /// Returns the total number of stored notifications.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` when the store contains no notifications.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_caps_at_fifty_and_orders_newest_first() {
        let mut store = NotificationStore::new();
        for i in 1..=60u64 {
            store.push(
                format!("Bildirim {i}"),
                format!("İçerik {i}"),
                NotificationCategory::Agent,
                1000 + i,
            );
        }
        assert_eq!(store.len(), MAX_NOTIFICATIONS);
        assert_eq!(store.items()[0].title, "Bildirim 60");
        assert_eq!(
            store.items()[MAX_NOTIFICATIONS - 1].title,
            "Bildirim 11"
        );
        assert_eq!(store.unread_count(), MAX_NOTIFICATIONS);
    }

    #[test]
    fn dismiss_mark_read_and_clear_all_behave_correctly() {
        let mut store = NotificationStore::new();
        let a = store.push("A", "Body A", NotificationCategory::System, 100);
        let b = store.push("B", "Body B", NotificationCategory::Voice, 120);
        assert_eq!(store.unread_count(), 2);

        assert!(store.dismiss(a));
        assert!(!store.dismiss(9999));
        assert_eq!(store.len(), 1);
        assert_eq!(store.items()[0].id, b);

        assert!(store.mark_all_read());
        assert!(!store.mark_all_read());
        assert_eq!(store.unread_count(), 0);

        store.clear_all();
        assert!(store.is_empty());
    }

    #[test]
    fn format_age_and_category_parsing() {
        assert_eq!(format_notification_age(100, 120), "şimdi");
        assert_eq!(format_notification_age(100, 220), "2 dk");
        assert_eq!(format_notification_age(100, 7300), "2 sa");
        assert_eq!(format_notification_age(0, 172_800), "2 g");

        assert_eq!(
            NotificationCategory::parse_name("ajan"),
            NotificationCategory::Agent
        );
        assert_eq!(
            NotificationCategory::parse_name("Voice"),
            NotificationCategory::Voice
        );
        assert_eq!(
            NotificationCategory::parse_name("raf"),
            NotificationCategory::Shelf
        );
        assert_eq!(
            NotificationCategory::parse_name("unknown"),
            NotificationCategory::Custom
        );
    }
}
