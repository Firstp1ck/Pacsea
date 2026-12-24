const menu = document.querySelector(".menu");
function toggleMenu(open) {
  menu.setAttribute("aria-expanded", String(open));
}
menu.onclick = () => toggleMenu(menu.getAttribute("aria-expanded") !== "true");
document.addEventListener("click", event => {
  if (!menu.contains(event.target)) toggleMenu(false);
});
document.addEventListener("keydown", event => {
  if (event.key === "Escape" && menu.getAttribute("aria-expanded") === "true") {
    toggleMenu(false);
    menu.focus();
  }
});
document.querySelector("header").addEventListener("focusout", event => {
  if (!event.currentTarget.contains(event.relatedTarget)) toggleMenu(false);
});

const statusBox = document.querySelector('[role="status"]');
let timer;
function announce(text) {
  clearTimeout(timer);
  statusBox.textContent = text;
  timer = setTimeout(() => { statusBox.textContent = ""; }, 3200);
}

for (const button of document.querySelectorAll(".copy button")) {
  button.onclick = async () => {
    if (button.ariaBusy === "true") return;
    button.ariaBusy = "true";
    const code = button.previousElementSibling;
    try {
      await navigator.clipboard.writeText(code.textContent);
      announce("Command copied");
    } catch {
      window.getSelection()?.selectAllChildren(code);
      announce("Clipboard unavailable. Copy the selected command manually.");
    } finally {
      button.ariaBusy = "false";
    }
  };
}

const views = document.querySelectorAll("[data-view]");
for (const view of views) {
  view.onclick = () => {
    const image = document.querySelector(".terminal img");
    const link = document.querySelector(".terminal a");
    image.src = new URL(view.dataset.view + ".svg", image.src);
    image.alt = "Pacsea example · " + view.textContent;
    link.href = image.src;
    document.querySelector(".caption").textContent = view.dataset.caption;
    for (const item of views) item.setAttribute("aria-pressed", String(item === view));
  };
}

for (const film of document.querySelectorAll("video")) {
  film.onplay = () => {
    for (const other of document.querySelectorAll("video")) {
      if (film !== other) other.pause();
    }
  };
  film.onerror = () => {
    const fallback = document.createElement("a");
    fallback.href = "https://github.com/Firstp1ck/Pacsea/releases/tag/walkthroughs-1";
    fallback.textContent = "Playback failed. Download the videos on GitHub ↗";
    film.replaceWith(fallback);
  };
}

// Keep directory routes usable when opening the build directly from disk.
if (location.protocol === "file:") {
  for (const link of document.links) {
    if (link.protocol === "file:" && link.pathname.endsWith("/")) link.pathname += "index.html";
  }
}
