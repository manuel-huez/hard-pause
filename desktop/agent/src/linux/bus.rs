//! The accessibility bus (AT-SPI), which works on X11 and Wayland.

use std::collections::HashMap;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Serialize;
use zbus::blocking::{connection, Connection};
use zbus::zvariant::{DynamicType, OwnedObjectPath, Type, Value};

pub(crate) const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// The longest wait for one answer.
const TIMEOUT: Duration = Duration::from_secs(1);

/// States of an element, as bit numbers.
pub(crate) const ACTIVE: u32 = 1;
pub(crate) const FOCUSED: u32 = 12;
pub(crate) const SELECTED: u32 = 23;
pub(crate) const SHOWING: u32 = 25;

/// An element: the bus name of its process and its path there.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Deserialize, Type)]
pub(crate) struct Node(String, OwnedObjectPath);

pub(crate) struct Bus(pub(crate) Connection);

impl Bus {
    /// Turns accessibility on for the session, so that browsers take part, and connects.
    pub(crate) fn connect() -> zbus::Result<Self> {
        let session = connection::Builder::session()?
            .method_timeout(TIMEOUT)
            .build()?;
        let bus = Some("org.a11y.Bus");
        session.call_method(
            bus,
            "/org/a11y/bus",
            Some(PROPERTIES),
            "Set",
            &("org.a11y.Status", "IsEnabled", Value::from(true)),
        )?;
        let address: String = session
            .call_method(bus, "/org/a11y/bus", bus, "GetAddress", &())?
            .body()
            .deserialize()?;
        connection::Builder::address(address.as_str())?
            .method_timeout(TIMEOUT)
            .build()
            .map(Self)
    }

    /// The root element and the process of every app that takes part.
    pub(crate) fn apps(&self) -> zbus::Result<Vec<(Node, u32)>> {
        let root = Node(REGISTRY.into(), OwnedObjectPath::try_from(ROOT)?);
        let apps: Vec<Node> = self.ask(&root, "Accessible", "GetChildren", &())?;
        Ok(apps
            .into_iter()
            .filter_map(|app| {
                let reply = self.0.call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "GetConnectionUnixProcessID",
                    &app.0,
                );
                let pid = reply.ok()?.body().deserialize().ok()?;
                Some((app, pid))
            })
            .collect())
    }

    fn ask<T: DeserializeOwned + Type>(
        &self,
        node: &Node,
        interface: &str,
        method: &str,
        arguments: &(impl Serialize + DynamicType),
    ) -> zbus::Result<T> {
        self.0
            .call_method(
                Some(node.0.as_str()),
                &node.1,
                Some(format!("org.a11y.atspi.{interface}").as_str()),
                method,
                arguments,
            )?
            .body()
            .deserialize()
    }

    pub(crate) fn children(&self, node: &Node) -> Vec<Node> {
        self.ask(node, "Accessible", "GetChildren", &())
            .unwrap_or_default()
    }

    pub(crate) fn has_state(&self, node: &Node, state: u32) -> bool {
        self.ask::<Vec<u32>>(node, "Accessible", "GetState", &())
            .is_ok_and(|bits| bits.first().is_some_and(|bits| bits & (1 << state) != 0))
    }

    pub(crate) fn role(&self, node: &Node) -> u32 {
        self.ask(node, "Accessible", "GetRole", &()).unwrap_or(0)
    }

    /// Chromium builds its elements only after a client asks for the attributes of one.
    pub(crate) fn attributes(&self, node: &Node) -> HashMap<String, String> {
        self.ask(node, "Accessible", "GetAttributes", &())
            .unwrap_or_default()
    }

    pub(crate) fn document_attributes(&self, node: &Node) -> HashMap<String, String> {
        self.ask(node, "Document", "GetAttributes", &())
            .unwrap_or_default()
    }

    pub(crate) fn name(&self, node: &Node) -> String {
        self.0
            .call_method(
                Some(node.0.as_str()),
                &node.1,
                Some(PROPERTIES),
                "Get",
                &("org.a11y.atspi.Accessible", "Name"),
            )
            .and_then(|reply| {
                let body = reply.body();
                let value: Value = body.deserialize()?;
                Ok(String::try_from(value)?)
            })
            .unwrap_or_default()
    }

    pub(crate) fn text(&self, node: &Node) -> String {
        self.ask(node, "Text", "GetText", &(0i32, -1i32))
            .unwrap_or_default()
    }

    pub(crate) fn press(&self, node: &Node) -> bool {
        self.ask(node, "Action", "DoAction", &0i32).unwrap_or(false)
    }
}
