"""Exercise the full metadata dialog's cover, source, action and search controls in Rune mode."""
from qt.core import QContextMenuEvent, QPoint, QWidget

from calibre.constants import is_rune
from calibre.customize.ui import metadata_plugins
from calibre.ebooks.metadata.book.base import Metadata
from calibre.ebooks.metadata.book.render import render_author_link
from calibre.ebooks.metadata.search_internet import all_author_searches, all_book_searches
from calibre.gui2 import Application
from calibre.gui2.metadata.basic_widgets import Cover, EditAction, Format, FormatList, ViewAction
from calibre.gui2.preferences.look_feel_tabs import DefaultAuthorLink
from calibre.utils.config_base import tweaks
from calibre.utils.img import image_from_data


class Book(QWidget):
    def to_book_metadata(self):
        return Metadata('A cover test', ['Renée A.'])


def main():
    assert is_rune and tweaks['hide_ai_features']
    app = Application([])
    parent = Book()
    widget = Cover(parent)
    assert not hasattr(widget, 'ai_generate_cover_button')
    for button in (widget.select_cover_button, widget.trim_cover_button, widget.download_cover_button, widget.generate_cover_button, widget.remove_cover_button):
        assert button in widget.buttons and button.isEnabled()
    downloads = []
    widget.download_cover.connect(lambda: downloads.append(True))
    widget.download_cover_button.click()
    assert downloads == [True]
    widget.generate_cover_button.click()
    generated = widget.current_val
    assert generated and not image_from_data(generated).isNull()
    widget.current_val = None
    widget.current_val = generated
    assert widget.current_val == generated
    assert list(metadata_plugins(['identify'])) and list(metadata_plugins(['cover']))

    formats = FormatList(parent)
    book_format = Format(formats, 'epub', 100)
    formats.setCurrentItem(book_format)
    formats.contextMenuEvent(QContextMenuEvent(QContextMenuEvent.Reason.Mouse, QPoint(0, 0)))
    assert not any(isinstance(action, (ViewAction, EditAction)) for action in formats.cm.actions())
    assert any(action.objectName() == 'epub' for action in formats.cm.actions())
    formats.cm.close()
    assert 'goodreads' not in set(all_author_searches()) | set(all_book_searches())
    assert render_author_link('search-goodreads', 'Renée')[0] == 'calibre'
    prefs = DefaultAuthorLink(parent)
    prefs.value = 'search-goodreads'
    assert prefs.choices.currentData() == 'search-calibre'
    assert prefs.choices.findData('search-goodreads-book') < 0
    assert prefs.choices.findData('search-wikipedia') >= 0
    app.processEvents()
    print('Passed Rune metadata controls, cover generation/replacement and built-in provider checks')


if __name__ == '__main__':
    main()
