//! Scheduled tasks (design ext-o4-scheduled-tasks.md): a sentence the user wrote, a schedule and a
//! target session; when it falls due the kernel posts the sentence to the session as the user.
//! This block (O4b) holds the pure parts only: the schedule shapes (`spec`) and when they fall
//! due (`occurrence`). Nothing calls them yet: storage (O4c), the background loop (O4d) and the
//! routes (O4e) come later.

pub mod occurrence;
pub mod spec;

#[cfg(test)]
mod tests;
