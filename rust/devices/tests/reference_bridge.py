# Runs inside calibre-debug with the same registry and settings as calibre.
import json
import os
import sys
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory


def drivers():
    from calibre.customize.ui import device_plugins, is_disabled
    from calibre.devices.folder_device.driver import FOLDER_DEVICE_FOR_CONFIG
    from calibre.devices.mtp.driver import MTP_DEVICE
    from calibre.devices.smart_device_app.driver import SMART_DEVICE_APP
    from calibre.devices.usbms.driver import USBMS

    transports = (
        (FOLDER_DEVICE_FOR_CONFIG, 'folder'), (MTP_DEVICE, 'MTP'),
        (SMART_DEVICE_APP, 'wireless'), (USBMS, 'USB mass storage'),
    )
    return [
        dict(name=d.name, enabled=not is_disabled(d),
             transport=next((label for cls, label in transports if isinstance(d, cls)), 'plugin'),
             origin=d.installation_type.name, models=[m.settings_key for m in d.model_metadata()],
             **{'class': f'{type(d).__module__}.{type(d).__qualname__}'})
        for d in device_plugins(include_disabled=True)
    ]


def book_record(book):
    return dict(title=book.title, authors=list(book.authors or ()), path=book.lpath)


def run(operation, args):
    if operation == 'drivers':
        return drivers()

    from calibre.devices.folder_device.driver import FOLDER_DEVICE

    device = FOLDER_DEVICE(args[0])
    device.set_progress_reporter(None)
    if operation == 'books':
        device.open(None, None)
        return [book_record(b) for b in device.books()]

    from calibre.db.legacy import LibraryDatabase

    library, book_id = args[1], int(args[2])
    if not (Path(library) / 'metadata.db').is_file():
        raise ValueError('Expected an existing calibre library')
    with closing(LibraryDatabase(library, read_only=True)) as library_db:
        api = library_db.new_api
        device.open(None, api.library_id)
        if not api.has_id(book_id):
            raise ValueError(f'Book {book_id} is missing from this library')
        if operation == 'formats':
            return dict(available=api.formats(book_id), preferred=device.settings().format_map)
        if operation != 'send':
            raise ValueError(f'Unknown operation {operation}')
        fmt = args[3].lower()
        if fmt not in [f.lower() for f in device.settings().format_map]:
            raise ValueError('The format is no longer enabled on this device')

        from calibre.gui2.device import DeviceManager
        from calibre.utils.filenames import ascii_filename

        # Use the GUI's upload routine for format-specific embedded metadata and
        # plugboards. This session owns only the user-selected folder, so do not
        # start DeviceManager's background USB detector.
        class Session:
            connected_device = device

            def device_or_fail(self):
                return self.connected_device

        session = Session()
        mi = api.get_metadata(book_id, get_cover=True)
        prefix = ascii_filename(f'{mi.title or _("Unknown")} - {mi.format_authors() or _("Unknown")}')
        name = f'{prefix}_{book_id}.{fmt}'
        with TemporaryDirectory() as tmp:
            copy = str(Path(tmp) / f'book.{fmt}')
            api.copy_format_to(book_id, fmt, copy)
            lists = DeviceManager._books(session)
            locations = DeviceManager._upload_books(session, [copy], [name], metadata=[mi], plugboards=api.pref('plugboards', {}))
            device.add_books_to_metadata(locations, [mi], lists)
            device.sync_booklists(lists)
            path = os.path.relpath(locations[0][0], device._main_prefix).replace(os.sep, '/')
            return book_record(next(b for b in lists[0] if b.lpath == path))


operation, args = sys.argv[1], sys.argv[2:]
if operation in ('books', 'send'):
    import hashlib
    from calibre.utils.lock import SingleInstance

    # Folder scans can write metadata.calibre too. Serialize the whole transfer
    # or scan, without creating lock files on a read-only device.
    lock_name = 'rune-folder-' + hashlib.sha256(os.fsencode(os.path.normcase(args[0]))).hexdigest()[:24]
    with SingleInstance(lock_name) as acquired:
        if not acquired:
            raise RuntimeError('Another Rune process is using this device folder')
        result = run(operation, args)
else:
    result = run(operation, args)
print('CALIBRE_DEVICE_RESULT ' + json.dumps(result, ensure_ascii=True))
