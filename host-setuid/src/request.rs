use std::env;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result};

/// A program for the server to run, as the forwarder was started
#[derive(Debug, PartialEq)]
pub struct Request {
    pub program: OsString,
    pub directory: OsString,
    /// with the program's name first
    pub arguments: Vec<OsString>,
    pub environment: Vec<(OsString, OsString)>,
}

impl Request {
    pub fn current(program: PathBuf, arguments: Vec<OsString>) -> Result<Self> {
        Ok(Request {
            program: program.into(),
            directory: env::current_dir().unwrap_or_else(|_| "/".into()).into(),
            arguments,
            environment: env::vars_os().collect(),
        })
    }

    /// NUL-separated: program, directory, argument count, arguments, then names and values of the environment
    pub fn encode(&self) -> Vec<u8> {
        let count = self.arguments.len().to_string();
        let mut fields = vec![
            self.program.as_bytes(),
            self.directory.as_bytes(),
            count.as_bytes(),
        ];
        fields.extend(self.arguments.iter().map(|argument| argument.as_bytes()));
        fields.extend(
            self.environment
                .iter()
                .flat_map(|(name, value)| [name.as_bytes(), value.as_bytes()]),
        );
        fields.join(&0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut fields = bytes
            .split(|byte| *byte == 0)
            .map(|field| OsString::from_vec(field.to_vec()));
        let mut next = || fields.next().context("truncated request");
        let program = next()?;
        let directory = next()?;
        let count: usize = next()?
            .to_str()
            .and_then(|count| count.parse().ok())
            .context("invalid argument count")?;
        let arguments = (0..count).map(|_| next()).collect::<Result<_>>()?;
        let environment = fields
            .collect::<Vec<_>>()
            .chunks_exact(2)
            .map(|variable| (variable[0].clone(), variable[1].clone()))
            .collect();
        Ok(Request {
            program,
            directory,
            arguments,
            environment,
        })
    }

    /// sets `name` in the environment unless it is there
    pub fn set_default(&mut self, name: &str, value: OsString) {
        if !self.environment.iter().any(|(known, _)| known == name) {
            self.environment.push((name.into(), value));
        }
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        if let Some((name, arguments)) = self.arguments.split_first() {
            command.arg0(name).args(arguments);
        }
        command
            .env_clear()
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .current_dir(&self.directory);
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(arguments: &[&str], environment: &[(&str, &str)]) -> Request {
        Request {
            program: "/usr/bin/sudo".into(),
            directory: "/home/u".into(),
            arguments: arguments.iter().map(OsString::from).collect(),
            environment: environment
                .iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        }
    }

    #[test]
    fn decodes_what_it_encodes() {
        for request in [
            request(&["sudo", "", "a b", "x=y"], &[("PATH", "/bin"), ("E", "")]),
            request(&["sudo", ""], &[]),
            request(&[], &[]),
        ] {
            assert_eq!(Request::decode(&request.encode()).unwrap(), request);
        }
    }

    #[test]
    fn keeps_a_variable_set_by_the_user() {
        let mut unset = request(&[], &[("PATH", "/bin")]);
        unset.set_default("NIX_REMOTE", "local?root=/r".into());
        assert_eq!(
            unset,
            request(&[], &[("PATH", "/bin"), ("NIX_REMOTE", "local?root=/r")])
        );
        let mut set = request(&[], &[("NIX_REMOTE", "daemon")]);
        set.set_default("NIX_REMOTE", "local?root=/r".into());
        assert_eq!(set, request(&[], &[("NIX_REMOTE", "daemon")]));
    }

    #[test]
    fn rejects_truncated_requests() {
        assert!(Request::decode(b"/usr/bin/sudo\0/\x002\0sudo").is_err());
        assert!(Request::decode(b"/usr/bin/sudo\0/\0many").is_err());
    }
}
