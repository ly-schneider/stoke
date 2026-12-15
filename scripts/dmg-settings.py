from pathlib import Path

app = Path(defines["app"])
files = [str(app)]
symlinks = {"Applications": "/Applications"}
background = defines["background"]
badge_icon = str(app / "Contents" / "Resources" / "icon.icns")
format = "UDZO"
window_rect = ((180, 160), (620, 350))
icon_locations = {"Stoke.app": (168, 204), "Applications": (452, 204)}
icon_size = 88
text_size = 13
