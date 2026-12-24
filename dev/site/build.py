"""Build the static site alongside rustdoc with Python 3.11+.

Run python3 dev/site/build.py target/doc --archive path/to/pacsea-walkthroughs-1.zip
or omit --archive to preview offline with links to the release.
"""

import argparse
from hashlib import sha256
from pathlib import Path
import shutil
import tomllib
from zipfile import ZipFile

SITE = Path(__file__).resolve().parent
ROOT = SITE.parents[1]
DEMOS = ROOT / "dev/demo-videos"
REPO = "https://github.com/Firstp1ck/Pacsea"
ARCHIVE = f"{REPO}/releases/download/walkthroughs-1/pacsea-walkthroughs-1.zip"
DIGEST = "9656647ecf420f3fc4d9a02c620b9a5111d5c92292005f539059afc62519783c"
DESCRIPTION = "Search, review and install Arch Linux and AUR packages in your terminal with Pacsea."
PAGES = {"videos": "Videos", "contributors": "Contributors", "social": "Social"}
EPISODES = [
    ("01-discovery", "Find and review Arch packages", "3:30"),
    ("02-news", "Read news and check Arch service status", "3:14"),
    ("03-cli", "Use Pacsea at the command line", "3:02"),
    ("04-transactions", "Review a package transaction", "3:02"),
    ("05-maintenance", "Maintain an Arch installation", "3:03"),
    ("06-pi-scan", "Explore Pi Scan (preview)", "3:10"),
    ("07-setup-repositories", "Set up tools and manage repositories", "3:06"),
    ("08-config-editor", "Edit the configuration (includes preview)", "3:04"),
]
# Public GitHub accounts on main at e85f573c, with one example per contributor.
CONTRIBUTORS = [
    ("Firstp1ck", 159012644, "Project creator and maintainer"),
    ("summoner001", 11212632, "Hungarian translations"),
    ("smrini", 161074055, "Desktop launcher, icon and Arch packaging"),
    ("Max-Guenther", 78586503, "Preflight review for available updates"),
    ("Bhaavyasinha", 188865085, "Rust documentation and tested examples"),
    ("CooperTrooper21", 81073802, "Package build checksums"),
    ("MS-Jahan", 27774290, "Manjaro mirrors and package labels"),
    ("zhicheng233", 71439504, "Support for disabled login lockouts"),
]
VIEWS = {
    "matches": ("Search", "Compare ripgrep from the extra repository with development builds from the AUR."),
    "recipe": ("PKGBUILD", "Ctrl+X opens the build script for the selected package."),
    "comments": ("AUR comments", "Ctrl+T shows comments from AUR users about the selected package."),
    "preflight": ("Preflight", "Review download size, disk space and dependencies before you confirm."),
}
INSTALL = [
    ("AUR · paru", "paru -S pacsea-bin"),
    ("AUR · yay", "yay -S pacsea-bin"),
    ("Cargo", "cargo install pacsea"),
    ("Launch", "pacsea"),
    ("Dry run", "pacsea --dry-run"),
]


def copy_field(command):
    return f"""<div class="copy"><code>{command}</code>
      <button aria-label="Copy {command}" title="Copy command">
        <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="8" y="8" width="13" height="13" rx="2"/>
          <path d="M15 5V4a1 1 0 0 0-1-1H4a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h1"/></svg>
      </button></div>"""


def commands(items):
    return "".join(f"<div><strong>{label}</strong>{copy_field(command)}</div>" for label, command in items)


def views():
    return "".join(
        f'<button data-view="{key}" data-caption="{caption}" '
        f'aria-pressed="{str(i == 0).lower()}">{label}</button>'
        for i, (key, (label, caption)) in enumerate(VIEWS.items())
    )


def people():
    return "".join(
        f"""<a href="https://github.com/{name}">
          <img width="66" height="66" alt="" src="https://avatars.githubusercontent.com/u/{avatar}?v=4&amp;s=144">
          <h3>{name} ↗</h3><p>{work}</p></a>"""
        for name, avatar, work in CONTRIBUTORS
    )


def film(base, episode, playable):
    slug, title, duration = episode
    poster = f"{base}assets/{slug}.png"
    source = f"{base}videos/{slug}.mp4"
    transcript = f"{REPO}/blob/main/dev/pacsea_demo_storyboard.md#shot-list"
    player = f'<a href="{ARCHIVE}"><img src="{poster}" alt="Download the video collection"></a>'
    if playable:
        player = f"""<video controls playsinline preload="none" aria-label="{title}"
            poster="{poster}" src="{source}"></video>"""
    return f"""<figure>{player}<figcaption>{title} · {duration}
        <a href="{transcript}">Captions ↗</a></figcaption></figure>"""


def link(href, label, current=False):
    state = ' aria-current="page"' if current else ""
    return f'<a href="{href}"{state}>{label}</a>'


def render(route, template, version, playable):
    base = "../" if route else "./"
    navigation = link(base, "Overview", not route)
    navigation += link(base + "#features" if route else "#features", "Features")
    navigation += "".join(link(f"{base}{key}/", name, key == route) for key, name in PAGES.items())
    films = [film(base, episode, playable) for episode in EPISODES]
    content = template.format(
        base=base, repo=REPO, version=version, people=people(), views=views(),
        archive=ARCHIVE, films="".join(films), first_film=films[0],
        installation=commands(INSTALL), quick_copy=copy_field(INSTALL[0][1]),
        install_link="""<a class="cta" href="#install"><svg viewBox="0 0 24 24" aria-hidden="true">
          <path d="M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5"/></svg>Install Pacsea</a>""",
    )
    return (SITE / "layout.html").read_text().format(
        page=route or "overview", base=base, repo=REPO, content=content, navigation=navigation,
        canonical=route + "/" if route else "",
        title=f"{PAGES[route]} | Pacsea" if route else "Pacsea | Arch packages in your terminal",
        description=DESCRIPTION,
    )


def build(output, archive=None):
    if archive:
        if sha256(archive.read_bytes()).hexdigest() != DIGEST:
            raise ValueError("Unexpected video archive. Check the walkthroughs-1 release.")
        (output / "videos").mkdir(parents=True, exist_ok=True)
        with ZipFile(archive) as videos:
            for slug, _, _ in EPISODES:
                videos.extract(f"{slug}.mp4", output / "videos")
    assets = output / "assets"
    shutil.copytree(SITE / "assets", assets, dirs_exist_ok=True)
    shutil.copy(ROOT / "data/assets/pacsea.svg", assets)
    for key in VIEWS:
        shutil.copy(DEMOS / f"01-discovery-pilot/assets/{key}.svg", assets)
    for slug, _, _ in EPISODES:
        shutil.copy(DEMOS / slug / "thumbnail.png", assets / f"{slug}.png")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    routes = {"": (SITE / "overview.html").read_text() + (SITE / "sections.html").read_text()}
    routes.update({key: (SITE / f"{key}.html").read_text() for key in PAGES})
    for route, template in routes.items():
        folder = output / route
        folder.mkdir(exist_ok=True)
        (folder / "index.html").write_text(render(route, template, version, bool(archive)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--archive", type=Path)
    args = parser.parse_args()
    build(args.output, args.archive)
