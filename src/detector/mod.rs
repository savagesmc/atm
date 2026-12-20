pub mod cascade;
pub mod identify;
pub mod parsers;
pub mod summary;
pub mod tokens;

pub use cascade::detect_pane;
pub use identify::{
    identify_agent, identify_agent_at, identify_agent_from_processes, is_bare_shell,
};
pub use summary::{extract_done_outcome_summary, is_generic_done_detail};
pub use tokens::{parse_footer_tokens, resolve_tokens};
