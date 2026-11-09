# dmgbuild settings for the Mac installer (no Finder scripting, so it works the same in CI):
#   dmgbuild -s tools/dmg-settings.py -D app=path/to/Cassett.app "Cassett" out.dmg
import os.path

ROOT = defines.get("root", os.getcwd())  # noqa: F821 (run from the repo, or pass -D root=...)
application = defines.get("app")  # noqa: F821 (dmgbuild provides `defines`)
appname = os.path.basename(application)

format = "UDZO"
filesystem = "HFS+"
files = [application]
symlinks = {"Applications": "/Applications"}
icon = os.path.join(ROOT, "src-tauri", "icons", "icon.icns")  # the mounted disk's own icon

# The window: dark artwork with an arrow, the app on its left mark, Applications on its right.
background = os.path.join(ROOT, "src-tauri", "installer", "dmg-background.png")
window_rect = ((200, 160), (660, 420))
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
default_view = "icon-view"
icon_size = 112
text_size = 13
icon_locations = {appname: (170, 230), "Applications": (490, 230)}
hide_extensions = [appname]
