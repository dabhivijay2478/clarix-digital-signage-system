use crate::{lan::PeerScreen, state::AppCore};

pub fn get_network_peers(core: &AppCore) -> Vec<PeerScreen> {
    core.lan.lock().unwrap().get_peers()
}




