//! Canonical Plan 9 `users` text rows and group labels. The signed `R9US`
//! envelope itself is owned by `crypto::identity::directory`.

#![forbid(unsafe_code)]

use crypto::identity::{Gid, Uid};

use crate::state::{GROUP_LABELS, Groups, group_label};

pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 27
        && bytes[0].is_ascii_alphabetic()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && name != "none"
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RowId {
    User(Uid),
    Group(Gid),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Row {
    id: RowId,
    name: String,
    leader: String,
    members: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Directory {
    rows: Vec<Row>,
}

fn decimal_u64(text: &str) -> Result<u64, String> {
    if text.is_empty()
        || (text.len() > 1 && text.starts_with('0'))
        || !text.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("not a canonical decimal id".to_string());
    }
    text.parse::<u64>().map_err(|_| "id overflow".to_string())
}

impl Directory {
    pub fn parse(body: &str) -> Result<Self, String> {
        let mut rows = Vec::new();
        for line in body.split_terminator('\n') {
            let fields: Vec<&str> = line.split(':').collect();
            if fields.len() != 4 {
                return Err("directory: expected id:name:leader:members".to_string());
            }
            if !valid_name(fields[1]) {
                return Err(format!("directory: invalid row name {:?}", fields[1]));
            }
            if !fields[2].is_empty() && !valid_name(fields[2]) {
                return Err(format!("directory: invalid leader {:?}", fields[2]));
            }
            let members = if fields[3].is_empty() {
                Vec::new()
            } else {
                let list: Vec<String> = fields[3].split(',').map(str::to_string).collect();
                if list.iter().any(|name| !valid_name(name)) {
                    return Err("directory: invalid member name".to_string());
                }
                list
            };
            let id = if let Some(gid) = fields[0].strip_prefix('g') {
                RowId::Group(Gid(decimal_u64(gid)?))
            } else {
                RowId::User(Uid::new(decimal_u64(fields[0])?).map_err(|_| "zero uid")?)
            };
            rows.push(Row { id, name: fields[1].to_string(), leader: fields[2].to_string(), members });
        }
        rows.sort_by_key(|row| match row.id {
            RowId::User(uid) => (0u8, uid.get()),
            RowId::Group(gid) => (1u8, gid.0),
        });
        for pair in rows.windows(2) {
            if pair[0].id == pair[1].id || pair[0].name == pair[1].name {
                return Err("directory: duplicate id or name".to_string());
            }
        }
        Ok(Self { rows })
    }

    pub fn render(&self) -> String {
        let mut rows = self.rows.clone();
        rows.sort_by_key(|row| match row.id {
            RowId::User(uid) => (0u8, uid.get()),
            RowId::Group(gid) => (1u8, gid.0),
        });
        let mut out = String::new();
        for row in rows {
            let id = match row.id {
                RowId::User(uid) => uid.get().to_string(),
                RowId::Group(gid) => format!("g{}", gid.0),
            };
            out.push_str(&id);
            out.push(':');
            out.push_str(&row.name);
            out.push(':');
            out.push_str(&row.leader);
            out.push(':');
            out.push_str(&row.members.join(","));
            out.push('\n');
        }
        out
    }

    pub fn user_name(&self, uid: Uid) -> Option<&str> {
        self.rows.iter().find_map(|row| match row.id {
            RowId::User(id) if id == uid => Some(row.name.as_str()),
            _ => None,
        })
    }

    pub fn group_names(&self, groups: &Groups) -> Vec<String> {
        groups
            .iter()
            .map(|gid| {
                self.rows
                    .iter()
                    .find_map(|row| match row.id {
                        RowId::Group(id) if id == Gid(gid) => Some(row.name.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| group_label(gid))
            })
            .collect()
    }

    pub fn first_user(&self) -> Option<(Uid, &str)> {
        self.rows.iter().filter_map(|row| match row.id {
            RowId::User(uid) => Some((uid, row.name.as_str())),
            RowId::Group(_) => None,
        }).min_by_key(|(uid, _)| uid.get())
    }

    pub fn ensure_user(
        &mut self,
        user: &str,
        uid: Uid,
        groups: &Groups,
    ) -> Result<bool, String> {
        if !valid_name(user) {
            return Err(format!("invalid user/client name {user:?}"));
        }
        let mut changed = false;
        match self.user_name(uid) {
            Some(existing) if existing != user => {
                return Err(format!("uid {uid} is already named {existing}"));
            }
            Some(_) => {}
            None => {
                if self.rows.iter().any(|row| row.name == user) {
                    return Err(format!("user name {user} already has another uid"));
                }
                self.rows.push(Row {
                    id: RowId::User(uid),
                    name: user.to_string(),
                    leader: String::new(),
                    members: Vec::new(),
                });
                changed = true;
            }
        }
        for gid in groups.iter() {
            let existing = self
                .rows
                .iter()
                .position(|row| matches!(row.id, RowId::Group(id) if id == Gid(gid)));
            let index = match existing {
                Some(index) => index,
                None => {
                    let label = GROUP_LABELS
                        .iter()
                        .find_map(|(id, name)| (*id == gid).then_some((*name).to_string()))
                        .unwrap_or_else(|| group_label(gid));
                    if self.rows.iter().any(|row| row.name == label) {
                        return Err(format!("group name {label} already has another gid"));
                    }
                    self.rows.push(Row {
                        id: RowId::Group(Gid(gid)),
                        name: label,
                        leader: String::new(),
                        members: vec![user.to_string()],
                    });
                    changed = true;
                    continue;
                }
            };
            if !self.rows[index].members.iter().any(|member| member == user) {
                self.rows[index].members.push(user.to_string());
                changed = true;
            }
        }
        Ok(changed)
    }
}
