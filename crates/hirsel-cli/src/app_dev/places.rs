//! [`PlaceCatalog`]: the dev session's [`Catalog`] over a [`Places`] server. Registration
//! hands a Place the listener the session reserved for it, so peers that learned the address
//! before anything started reach it. A launch resolves the Place's service arguments by the
//! session's one rule and returns once the Place serves its selected release, which is what
//! `Started` and `Healthy` waits on a Place observe.
use super::session::resolve;
use super::supervise::Reservations;
use super::wire::{Catalog, DevReply, ServiceArg};
use std::collections::BTreeMap;
use std::io;
use std::net::TcpListener;

/// Serve one App Place per member key.
pub trait Places {
    /// Evidence of a Place serving its release.
    type Served: Clone;
    /// Serve `key` on `listener` with `args` after its argument zero, and return once it
    /// serves its selected release with an open Store. A second call for a serving key
    /// keeps the running Place, which follows its own source edits.
    fn serve(
        &mut self,
        key: &str,
        listener: TcpListener,
        args: Vec<String>,
        assembly: &[u8; 32],
    ) -> io::Result<Self::Served>;
    fn stop_all(&mut self) -> io::Result<()>;
}

pub struct PlaceCatalog<P> {
    pub places: P,
    shared: Reservations,
    listeners: BTreeMap<String, TcpListener>,
}

impl<P: Places> PlaceCatalog<P> {
    pub fn new(places: P, shared: Reservations) -> Self {
        Self {
            places,
            shared,
            listeners: BTreeMap::new(),
        }
    }
}

fn refused<C>(why: impl Into<String>) -> DevReply<C> {
    DevReply {
        child: None,
        error: why.into(),
        place: None,
    }
}

impl<P: Places> Catalog for PlaceCatalog<P> {
    type Child = P::Served;
    type Mode = ();

    fn register(&mut self, key: &str, listen: &str) -> io::Result<DevReply<P::Served>> {
        let listener = if listen.is_empty() {
            // A Place with no declared export still serves its dev controls somewhere.
            TcpListener::bind("127.0.0.1:0")?
        } else {
            match self.shared.lock().unwrap().take_listener(key, listen) {
                Some(listener) => listener,
                None => return Ok(refused(format!("{listen} is not reserved for {key}"))),
            }
        };
        self.listeners.insert(key.to_owned(), listener);
        Ok(DevReply {
            child: None,
            error: String::new(),
            place: None,
        })
    }

    fn launch(
        &mut self,
        key: &str,
        assembly: &[u8; 32],
        args: &[ServiceArg],
        _: &(),
    ) -> io::Result<DevReply<P::Served>> {
        let Some(listener) = self.listeners.get(key) else {
            return Ok(refused(format!("{key} is not registered")));
        };
        let listener = listener.try_clone()?;
        let mut text = Vec::new();
        {
            let shared = self.shared.lock().unwrap();
            for a in args {
                match a {
                    ServiceArg::ArgText(t) => text.push(t.clone()),
                    ServiceArg::ArgEndpoint(e) => match resolve(&shared.addresses, key, e) {
                        Ok(Some(v)) => text.push(v),
                        Ok(None) => {}
                        Err(why) => return Ok(refused(why)),
                    },
                }
            }
        }
        let served = self.places.serve(key, listener, text, assembly)?;
        self.shared.lock().unwrap().serving.insert(key.to_owned());
        Ok(DevReply {
            child: Some(served),
            error: String::new(),
            place: None,
        })
    }
}
