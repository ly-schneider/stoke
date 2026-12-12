//! The command logic, grouped like the IPC contract. Each file adds methods to `Core`.

mod accounts;
mod compose;
mod mail;
mod people;
mod prefs;

pub(crate) use mail::safe_file_name;

#[cfg(test)]
mod tests;
