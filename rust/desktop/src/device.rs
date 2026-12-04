use crate::{State, Update, dialog};
use calibre_compat::command;
use calibre_devices::{DeviceBook, Driver, drivers, folder_books, send_to_folder};
use rune::Tx;
use std::{io, path::PathBuf, process::Command};

#[derive(Default)]
pub(crate) struct Devices {
    pub visible: bool,
    pub drivers: Vec<Driver>,
    pub folder: Option<PathBuf>,
    pub books: Vec<DeviceBook>,
}

fn debugger() -> io::Result<Command> {
    command("calibre-debug")
}

impl State {
    pub fn show_devices(&mut self) {
        self.devices.visible = true;
        self.run("Loading device drivers…", || {
            let plugins = debugger().and_then(drivers).map_err(|e| e.to_string())?;
            Ok(Update::Drivers(plugins))
        });
    }

    pub fn open_device_folder(&mut self, tx: &mut Tx) {
        tx.open_folder(
            dialog("Connect a folder as a device"),
            |s: &mut State, res, _| {
                if let Some(dir) = s.picked(res) {
                    s.run("Reading device library…", move || {
                        let books = debugger()
                            .and_then(|cmd| folder_books(cmd, &dir))
                            .map_err(|e| e.to_string())?;
                        Ok(Update::Folder(dir, books, String::new()))
                    });
                }
            },
        );
    }

    pub fn send_book(&mut self) {
        if let (Some(dir), Some(root), Some(id)) =
            (self.devices.folder.clone(), self.root(), self.selected)
        {
            self.run("Sending book to device…", move || {
                let sent = send_to_folder(debugger, &dir, &root, id).map_err(|e| e.to_string())?;
                let books = debugger()
                    .and_then(|cmd| folder_books(cmd, &dir))
                    .map_err(|e| {
                        format!("Sent {}, but could not refresh device: {e}", sent.title)
                    })?;
                Ok(Update::Folder(dir, books, format!("Sent {}", sent.title)))
            });
        }
    }
}
