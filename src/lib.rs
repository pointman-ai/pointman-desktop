//! agent-desktop (github.com/vercel-labs/agent-desktop) on Pointman's machines: `install` puts its pinned release
//! in the extension's state folder, `cli` runs one call and reads its answer, `picture` halves a Retina screenshot,
//! and `session` finds what a Linux desktop's programs need that the node's service doesn't have. `outline` is an
//! answer as short text for an agent, and `looks` what each agent last saw, to answer only what changed. `operator`
//! works at a goal by itself, `script` does the steps it was given, and `gate` is what it may do without asking. `login` is a saved login, typed without
//! anyone seeing it. `kept` writes each step down, where its person turned that on.

pub mod cli;
pub mod gate;
pub mod install;
pub mod kept;
pub mod login;
pub mod looks;
pub mod operator;
pub mod outline;
pub mod picture;
pub mod script;
pub mod session;
