//! Service logos from Mirakurun: fetched once per logo on a background thread and kept as the
//! PNGs Mirakurun serves. Services of one network often share a logo id, so each id is fetched
//! once.

use std::collections::HashMap;
use std::sync::{Arc, mpsc};

use marin_source::{Client, Service, ServiceItemId};

pub type Png = Arc<[u8]>;

#[derive(Default)]
pub struct Logos {
    pngs: HashMap<ServiceItemId, Png>,
    rx: Option<mpsc::Receiver<(Vec<ServiceItemId>, Png)>>,
}

impl Logos {
    pub fn fetch(client: Client, services: &[Service]) -> Self {
        let groups = groups(services);
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("marin-logos".into())
            .spawn(move || {
                let runtime = crate::tokio_runtime();
                let mut fetched = 0;
                for ids in groups {
                    let png = match runtime.block_on(client.logo(ids[0])) {
                        Ok(png) => png,
                        Err(e) => {
                            eprintln!("marin: logo of {}: {e}", ids[0]);
                            continue;
                        }
                    };
                    fetched += 1;
                    if tx.send((ids, Png::from(&png[..]))).is_err() {
                        return;
                    }
                }
                println!("logos: fetched {fetched}");
            })
            .expect("spawn logo thread");
        Logos { pngs: HashMap::new(), rx: Some(rx) }
    }

    /// Takes in the logos fetched since the last call and returns them.
    pub fn poll(&mut self) -> Vec<(ServiceItemId, Png)> {
        let Some(rx) = &self.rx else { return Vec::new() };
        let mut arrived = Vec::new();
        for (ids, png) in rx.try_iter() {
            for id in ids {
                self.pngs.insert(id, png.clone());
                arrived.push((id, png.clone()));
            }
        }
        arrived
    }

    pub fn get(&self, id: ServiceItemId) -> Option<&Png> {
        self.pngs.get(&id)
    }
}

/// The services with a logo, grouped by the logo they share, in the order they first appear.
pub fn groups(services: &[Service]) -> Vec<Vec<ServiceItemId>> {
    let mut index: HashMap<(u16, i64), usize> = HashMap::new();
    let mut groups: Vec<Vec<ServiceItemId>> = Vec::new();
    for s in services.iter().filter(|s| s.has_logo_data) {
        let key = (s.network_id.0, s.logo_id.unwrap_or(-(s.id.0 as i64)));
        let i = *index.entry(key).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[i].push(s.id);
    }
    groups
}

#[cfg(test)]
mod tests {
    use marin_source::{NetworkId, ServiceId};

    use super::*;

    fn service(id: u64, network: u16, logo: Option<i64>, has_logo: bool) -> Service {
        Service {
            id: ServiceItemId(id),
            service_id: ServiceId(id as u16),
            network_id: NetworkId(network),
            name: format!("s{id}"),
            service_type: 1,
            logo_id: logo,
            has_logo_data: has_logo,
            remote_control_key_id: None,
            channel: None,
        }
    }

    #[test]
    fn services_sharing_a_logo_fetch_it_once() {
        let services = [
            service(1, 10, Some(5), true),
            service(2, 10, Some(5), true),
            service(3, 20, Some(5), true),
            service(4, 10, Some(6), false),
            service(5, 10, None, true),
            service(6, 10, None, true),
        ];
        let ids = |g: &[u64]| g.iter().map(|&i| ServiceItemId(i)).collect::<Vec<_>>();
        assert_eq!(groups(&services), vec![ids(&[1, 2]), ids(&[3]), ids(&[5]), ids(&[6])]);
    }
}
