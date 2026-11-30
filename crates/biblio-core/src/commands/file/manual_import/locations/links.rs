use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

use super::{Location, probe_location};

pub(super) fn uses_entry(path: &Path, selected: &Location) -> io::Result<bool> {
    let mut trace = LinkTrace {
        selected,
        expanding: Vec::new(),
        remaining: 40,
    };
    Ok(matches!(
        trace.resolve(path, &mut PathBuf::new())?,
        LinkResult::UsesSource
    ))
}

enum LinkResult {
    Resolved,
    UsesSource,
    ClosedCycle,
}

struct LinkTrace<'a> {
    selected: &'a Location,
    expanding: Vec<Location>,
    remaining: usize,
}

impl LinkTrace<'_> {
    // Check each directory entry before following it. A cycle closes only
    // when a link is encountered inside the expansion of its own target.
    fn resolve(&mut self, path: &Path, resolved: &mut PathBuf) -> io::Result<LinkResult> {
        for component in path.components() {
            match component {
                Component::ParentDir => {
                    resolved.pop();
                }
                Component::CurDir => {}
                Component::Normal(name) => {
                    let entry = resolved.join(name);
                    if !fs::symlink_metadata(&entry)?.is_symlink() {
                        resolved.push(name);
                        continue;
                    }
                    let location = probe_location(&entry)?;
                    if location == *self.selected {
                        return Ok(LinkResult::UsesSource);
                    }
                    if self.expanding.contains(&location) {
                        return Ok(LinkResult::ClosedCycle);
                    }
                    self.remaining = self
                        .remaining
                        .checked_sub(1)
                        .ok_or_else(|| io::Error::other("Too many symbolic links"))?;
                    self.expanding.push(location);
                    match self.resolve(&fs::read_link(entry)?, resolved)? {
                        LinkResult::Resolved => {
                            self.expanding.pop();
                        }
                        stop => return Ok(stop),
                    }
                }
                _ => resolved.push(component),
            }
        }
        Ok(LinkResult::Resolved)
    }
}
