use crate::config::Config;
pub use omc_rollout::ARCHIVED_SESSIONS_SUBDIR;
pub use omc_rollout::Cursor;
pub use omc_rollout::INTERACTIVE_SESSION_SOURCES;
pub use omc_rollout::RolloutRecorder;
pub use omc_rollout::RolloutRecorderParams;
pub use omc_rollout::SESSIONS_SUBDIR;
pub use omc_rollout::SessionMeta;
pub use omc_rollout::SortDirection;
pub use omc_rollout::ThreadItem;
pub use omc_rollout::ThreadSortKey;
pub use omc_rollout::ThreadsPage;
pub use omc_rollout::append_thread_name;
pub use omc_rollout::find_archived_thread_path_by_id_str;
#[deprecated(note = "use find_thread_path_by_id_str")]
pub use omc_rollout::find_conversation_path_by_id_str;
pub use omc_rollout::find_thread_meta_by_name_str;
pub use omc_rollout::find_thread_name_by_id;
pub use omc_rollout::find_thread_names_by_ids;
pub use omc_rollout::find_thread_path_by_id_str;
pub use omc_rollout::parse_cursor;
pub use omc_rollout::read_head_for_summary;
pub use omc_rollout::read_session_meta_line;
pub use omc_rollout::rollout_date_parts;

impl omc_rollout::RolloutConfigView for Config {
    fn codex_home(&self) -> &std::path::Path {
        self.codex_home.as_path()
    }

    fn sqlite_config(&self) -> &omc_state::SqliteConfig {
        self.sqlite_config()
    }

    fn cwd(&self) -> &std::path::Path {
        self.cwd.as_path()
    }

    fn model_provider_id(&self) -> &str {
        self.model_provider_id.as_str()
    }

    fn generate_memories(&self) -> bool {
        self.memories.generate_memories
    }
}

pub(crate) mod list {
    pub use omc_rollout::find_thread_path_by_id_str;
}

#[cfg(test)]
pub(crate) mod recorder {
    pub use omc_rollout::RolloutRecorder;
}

pub(crate) use crate::session_rollout_init_error::map_session_init_error;

pub(crate) mod truncation {
    pub(crate) use crate::thread_rollout_truncation::*;
}
