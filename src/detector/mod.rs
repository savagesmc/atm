pub mod cascade;
pub mod identify;
pub mod parsers;

pub use cascade::detect_pane;
pub use identify::{
    identify_agent, identify_agent_at, identify_agent_from_processes, is_bare_shell,
};
