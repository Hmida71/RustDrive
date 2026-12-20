//! Persistent grammers session (DPAPI-protected JSON), no SQLite/libsql needed.
use crate::native;
use grammers_session::types::{DcOption, PeerId, PeerInfo, UpdateState, UpdatesState};
use grammers_session::{BoxFuture, Session, SessionData};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

#[derive(Serialize, Deserialize)]
struct Mirror {
    home_dc: i32,
    dc_options: HashMap<i32, DcOption>,
    peer_infos: Vec<(PeerId, PeerInfo)>,
    updates_state: UpdatesState,
}

pub struct JsonSession {
    data: RwLock<SessionData>,
    file: PathBuf,
}

impl JsonSession {
    pub fn load(file: &Path) -> Self {
        if let Some(raw) = native::read_protected(file) {
            if let Ok(m) = serde_json::from_slice::<Mirror>(&raw) {
                let data = SessionData {
                    home_dc: m.home_dc,
                    dc_options: m.dc_options,
                    peer_infos: m.peer_infos.into_iter().collect(),
                    updates_state: m.updates_state,
                };
                return Self { data: RwLock::new(data), file: file.to_path_buf() };
            }
        }
        Self { data: RwLock::new(SessionData::default()), file: file.to_path_buf() }
    }

    pub fn persist(&self) {
        let d = self.data.read().unwrap();
        let m = Mirror {
            home_dc: d.home_dc,
            dc_options: d.dc_options.clone(),
            peer_infos: d.peer_infos.iter().map(|(k, v)| (*k, v.clone())).collect(),
            updates_state: d.updates_state.clone(),
        };
        drop(d);
        if let Ok(json) = serde_json::to_vec(&m) {
            let _ = native::write_protected(&self.file, &json);
        }
    }

    pub fn wipe(&self, file: &Path) {
        let _ = std::fs::remove_file(file);
        let mut d = self.data.write().unwrap();
        *d = SessionData::default();
    }
}

fn io_err() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Other, "session store error")
}

impl Session for JsonSession {
    type Error = std::io::Error;

    fn home_dc_id(&self) -> Result<i32, Self::Error> {
        Ok(self.data.read().map_err(|_| io_err())?.home_dc)
    }

    fn set_home_dc_id(&self, dc_id: i32) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            self.data.write().map_err(|_| io_err())?.home_dc = dc_id;
            self.persist();
            Ok(())
        })
    }

    fn dc_option(&self, dc_id: i32) -> Result<Option<DcOption>, Self::Error> {
        Ok(self.data.read().map_err(|_| io_err())?.dc_options.get(&dc_id).cloned())
    }

    fn set_dc_option(&self, dc_option: &DcOption) -> BoxFuture<'_, Result<(), Self::Error>> {
        let opt = dc_option.clone();
        Box::pin(async move {
            self.data.write().map_err(|_| io_err())?.dc_options.insert(opt.id, opt.clone());
            self.persist();
            Ok(())
        })
    }

    fn peer(&self, peer: PeerId) -> BoxFuture<'_, Result<Option<PeerInfo>, Self::Error>> {
        Box::pin(async move {
            Ok(self.data.read().map_err(|_| io_err())?.peer_infos.get(&peer).cloned())
        })
    }

    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            self.data.write().map_err(|_| io_err())?.peer_infos.insert(peer.id(), peer);
            Ok(())
        })
    }

    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, Self::Error>> {
        Box::pin(async move {
            Ok(self.data.read().map_err(|_| io_err())?.updates_state.clone())
        })
    }

    fn set_update_state(&self, update: UpdateState) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            let mut d = self.data.write().map_err(|_| io_err())?;
            match update {
                UpdateState::All(s) => d.updates_state = s,
                UpdateState::Primary { pts, date, seq } => {
                    d.updates_state.pts = pts;
                    d.updates_state.date = date;
                    d.updates_state.seq = seq;
                }
                UpdateState::Secondary { qts } => d.updates_state.qts = qts,
                UpdateState::Channel { id, pts } => {
                    d.updates_state.channels.retain(|c| c.id != id);
                    d.updates_state.channels.push(grammers_session::types::ChannelState { id, pts });
                }
            }
            drop(d);
            self.persist();
            Ok(())
        })
    }
}
