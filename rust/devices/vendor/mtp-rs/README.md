# mtp-rs for Bindery

Bindery vendors [mtp-rs 0.41.0](https://github.com/vdavid/mtp-rs) by David Veszelovszki under the [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE) license. The manifest omits upstream demos and standalone test targets.

Local changes to preserve when updating the dependency include the following.

- Windows exposes storage object IDs, friendly names and storage types for reader identification.
- USB avoids bulk property listings on Android, Sony NWZ and Aricent firmware that cannot handle them. Bindery also selects listing, timeout and read padding behavior by USB ID.
- The session recognizes Samsung's wide object size field and uses the same layout when uploading.

See the [reader guide](../../README.md) for compatibility checks and hardware limitations.
