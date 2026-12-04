"""Verify the packaged device-manager UI routes in an isolated offscreen library."""
import os
import sys
import tempfile
import threading
import traceback
from pathlib import Path


def main():
    from qt.core import QTimer
    from calibre.constants import is_rune
    from calibre.gui2.actions.device import SmartdeviceDialog
    from calibre.gui2.device import DeviceManager
    from calibre.gui2.main import GuiRunner, dynamic, init_qt, run_gui_
    from calibre.gui2 import gprefs
    assert is_rune
    if not os.environ.get('CALIBRE_CONFIG_DIRECTORY'):
        raise SystemExit('Set CALIBRE_CONFIG_DIRECTORY to a disposable directory before running this test.')
    # Only a temporary library may be opened. Suppress hardware enumeration in this UI test.
    DeviceManager.detect_device = lambda self: None
    def show_error(self, title, message, det_msg=''):
        raise RuntimeError(f'{title}: {message}\n{det_msg}')

    GuiRunner.show_error = show_error
    calls = []
    SmartdeviceDialog.exec = lambda self: calls.append('wireless')
    with tempfile.TemporaryDirectory() as tmp:
        from calibre.db.legacy import LibraryDatabase
        library = Path(tmp) / 'Fixture'
        db = LibraryDatabase(str(library))
        db.close()
        dynamic.set('welcome_wizard_was_run', True)
        gprefs['show_splash_screen'] = False
        args = ['calibre', '--with-library', str(library), 'calibre://rune-wireless']
        app, opts, args = init_qt(args)
        start_gui = GuiRunner.start_gui

        def verify(runner):
            try:
                gui = runner.main
                assert gui is not None
                assert {'Connect Share', 'Store', 'Edit Metadata', 'Send To Device'} <= gui.iactions.keys()
                assert not {'Tweak ePub', 'Polish Books', 'Edit ToC', 'Discuss book with AI', 'Fetch News', 'Plugin Updater'} & gui.iactions.keys()
                assert calls == ['wireless'], calls
                print('Device-manager window initialized and routed the wireless action.', flush=True)
                os._exit(0)
            except BaseException:
                traceback.print_exc()
                os._exit(1)

        def checked(runner, db):
            start_gui(runner, db)
            QTimer.singleShot(900, lambda: verify(runner))

        GuiRunner.start_gui = checked
        import faulthandler

        def timed_out():
            faulthandler.dump_traceback()
            os._exit(2)

        watchdog = threading.Timer(18, timed_out)
        watchdog.daemon = True
        watchdog.start()
        run_gui_(opts, args, app)
        raise SystemExit('Window closed before verification')


if __name__ == '__main__':
    main()
