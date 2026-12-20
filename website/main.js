// Language switch, the live editor demo, release details and copy buttons.
(() => {
  const REPO = "anvuive456/xcode_alternate";
  const RELEASES = `https://github.com/${REPO}/releases`;

  // Vietnamese is in the HTML; it is read from the page when it loads.
  const EN = {
    skip: "Skip to content",
    navLabel: "Page",
    navFeatures: "Features",
    navInstall: "Install",
    langLabel: "Language",
    heroTitle: "Edit SwiftUI. See it right away.",
    heroLead: "A lightweight SwiftUI editor for macOS. Previews really run, on your Mac or in iOS Simulator, and update when you stop typing.",
    download: "Download for macOS",
    seeInstall: "How to install",
    releaseNote: "For Apple silicon and Intel, macOS 13 or later. Requires Xcode.",
    editorLabel: "Editable SwiftUI code",
    titleLabel: "Title",
    subtitleLabel: "Subtitle",
    tintLabel: "Change the background color",
    radiusLabel: "Corner radius",
    statusLive: "Live",
    statusBuilding: "Building…",
    demoCaption: "Edit the text, click the color or change the corner radius in the code. The preview on the right follows, as it does in the app.",
    previewTitle: "Previews are real apps, not pictures",
    previewLead: "Each <code>#Preview</code> is compiled and run, so buttons, text fields and scrolling all work. Run it on My Mac or on an iPhone Simulator, whose screen appears right in the canvas. If a build fails, the last view stays and the error shows in the Build Console.",
    shotEditorAlt: "Alternate Xcode with ContentView.swift of the Pocket Tasks project open, and its preview running on an iPhone Simulator on the right.",
    f1t: "Completion and go to definition",
    f1d: "Xcode's SourceKit-LSP provides completion, hover, rename, find references and formatting.",
    f2t: "Opens Xcode projects",
    f2d: "The same group tree as Xcode. Pick a scheme and edit build settings, signing and build phases in the app.",
    f3t: "Swift packages and single files",
    f3d: "Open a folder with <code>Package.swift</code>, or just one Swift file with a <code>#Preview</code>.",
    f4t: "Fast and light",
    f4d: "Written in Rust with a GPU-drawn interface. Previews run in their own process, so a crashing view does not take the editor down.",
    assetsTitle: "Asset catalogs, as in Xcode",
    assetsLead: "Open an <code>.xcassets</code> to manage images, colors and app icons. Drop images from Finder, choose Any/Dark, and set colors by hex or by channel. Changes are written to <code>Contents.json</code> right away, and previews rebuild.",
    shotAssetsAlt: "The asset catalog editor showing the Logo image set with 1x, 2x and 3x wells.",
    installTitle: "Install",
    s1t: "Install Xcode",
    s1d: "Alternate Xcode uses Xcode's Swift compiler, SDKs and iOS Simulator. Install Xcode from the <a href=\"https://apps.apple.com/app/xcode/id497799835\">App Store</a> and open it once to accept its license. If anything is missing, the app tells you when it opens.",
    s2t: "Download and install the app",
    s2d: "Download the DMG above, open it, and drag <strong>Alternate Xcode</strong> into <strong>Applications</strong>.",
    s3t: "Open it the first time",
    s3d: "This version is not notarized by Apple yet, so macOS blocks the first launch. After it is blocked, go to <strong>System Settings → Privacy &amp; Security</strong> and click <strong>Open Anyway</strong>. Or run this in Terminal, then open the app again:",
    copy: "Copy",
    copied: "Copied",
    s4t: "Open a project and run a preview",
    s4d: "Choose <strong>Open Project or Folder…</strong> and pick a folder, an <code>.xcodeproj</code>, a <code>Package.swift</code> or a Swift file. Open a file with a <code>#Preview</code> and press <kbd>⌘</kbd><kbd>R</kbd>.",
    reqTitle: "Requirements",
    req1: "macOS 13 or later, on Apple silicon or Intel",
    req2: "The full Xcode from the App Store (the Command Line Tools are not enough)",
    req3: "iOS previews also need an iOS Simulator runtime, from Xcode → Settings → Components",
    footer: "Alternate Xcode is an independent project, not affiliated with Apple. Xcode, SwiftUI and macOS are trademarks of Apple Inc.",
    footerSource: "Source code and issues on GitHub",
    footerReleases: "All releases",
    pageTitle: "Alternate Xcode: a SwiftUI editor with live previews for macOS",
    pageDescription: "A lightweight SwiftUI editor for macOS. Previews really run, on your Mac or in iOS Simulator, and update when you stop typing.",
    demoTitle: "Good morning",
    demoSubtitle: "3 tasks left for today",
    releaseVersion: (version, size) => `Version ${version}, ${size}. For Apple silicon and Intel, macOS 13 or later. Requires Xcode.`,
    releaseMissing: "No release has been published yet. The button opens the releases page.",
  };

  const VI = {
    copied: "Đã sao chép",
    statusBuilding: "Đang build…",
    demoTitle: "Chào buổi sáng",
    demoSubtitle: "Còn 3 việc cho hôm nay",
    releaseVersion: (version, size) => `Bản ${version}, ${size}. Cho Apple silicon và Intel, macOS 13 trở lên. Cần cài Xcode.`,
    releaseMissing: "Chưa có bản phát hành nào. Nút tải sẽ mở trang Releases.",
  };

  const html = document.documentElement;
  const nodes = {
    text: [...document.querySelectorAll("[data-i18n]")],
    aria: [...document.querySelectorAll("[data-i18n-aria]")],
    alt: [...document.querySelectorAll("[data-i18n-alt]")],
  };
  for (const node of nodes.text) VI[node.dataset.i18n] = node.innerHTML;
  for (const node of nodes.aria) VI[node.dataset.i18nAria] = node.getAttribute("aria-label");
  for (const node of nodes.alt) VI[node.dataset.i18nAlt] = node.getAttribute("alt");
  VI.pageTitle = document.title;
  VI.pageDescription = document.querySelector('meta[name="description"]').content;

  let lang = "vi";
  let release = null; // { version, size } or "missing"
  const t = (key) => (lang === "en" ? EN : VI)[key];

  // ---- Live demo -------------------------------------------------------

  const titleInput = document.getElementById("title-input");
  const subtitleInput = document.getElementById("subtitle-input");
  const radiusInput = document.getElementById("radius-input");
  const tintButton = document.getElementById("tint-button");
  const card = document.getElementById("preview-card");
  const previewTitle = document.getElementById("preview-title");
  const previewSubtitle = document.getElementById("preview-subtitle");
  const statusDot = document.getElementById("status-dot");
  const statusText = document.getElementById("status-text");

  // Deeper than SwiftUI's system colors, so white text stays readable (WCAG AA).
  const TINTS = [
    ["blue", "#0a63d6"],
    ["indigo", "#4b47d6"],
    ["green", "#1d7a3b"],
    ["orange", "#a85400"],
    ["pink", "#c2185b"],
  ];
  let tint = 0;
  // Text fields the visitor changed keep their text when the language changes.
  const edited = new Set();
  let timer = 0;
  const reduceMotion = matchMedia("(prefers-reduced-motion: reduce)");
  const sizesItself = CSS.supports("field-sizing", "content");

  function fit(input) {
    if (!sizesItself) input.style.width = `${Math.max(2, input.value.length + 1)}ch`;
  }

  function render() {
    previewTitle.textContent = titleInput.value;
    previewSubtitle.textContent = subtitleInput.value;
    const radius = Math.min(40, Math.max(0, Number(radiusInput.value) || 0));
    card.style.borderRadius = `${radius}px`;
    card.style.setProperty("--tint", TINTS[tint][1]);
    tintButton.textContent = TINTS[tint][0];
  }

  // Like the app, rebuild shortly after typing stops.
  function edit(event) {
    if (event?.target?.type === "text") edited.add(event.target.id);
    fit(titleInput);
    fit(subtitleInput);
    clearTimeout(timer);
    if (reduceMotion.matches) {
      render();
      return;
    }
    card.classList.add("building");
    statusDot.classList.add("building");
    statusText.textContent = t("statusBuilding");
    timer = setTimeout(() => {
      render();
      card.classList.remove("building");
      statusDot.classList.remove("building");
      statusText.textContent = t("statusLive");
    }, 450);
  }

  titleInput.addEventListener("input", edit);
  subtitleInput.addEventListener("input", edit);
  radiusInput.addEventListener("input", edit);
  tintButton.addEventListener("click", () => {
    tint = (tint + 1) % TINTS.length;
    tintButton.textContent = TINTS[tint][0];
    edit();
  });

  // ---- Language --------------------------------------------------------

  function applyLanguage(next) {
    lang = next;
    html.lang = lang;
    for (const node of nodes.text) node.innerHTML = t(node.dataset.i18n);
    for (const node of nodes.aria) node.setAttribute("aria-label", t(node.dataset.i18nAria));
    for (const node of nodes.alt) node.setAttribute("alt", t(node.dataset.i18nAlt));
    document.title = t("pageTitle");
    document.querySelector('meta[name="description"]').content = t("pageDescription");
    for (const button of document.querySelectorAll("[data-lang]")) {
      button.setAttribute("aria-pressed", String(button.dataset.lang === lang));
    }
    if (!edited.has(titleInput.id)) titleInput.value = t("demoTitle");
    if (!edited.has(subtitleInput.id)) subtitleInput.value = t("demoSubtitle");
    fit(titleInput);
    fit(subtitleInput);
    render();
    showRelease();
  }

  for (const button of document.querySelectorAll("[data-lang]")) {
    button.addEventListener("click", () => {
      localStorage.setItem("lang", button.dataset.lang);
      applyLanguage(button.dataset.lang);
    });
  }

  // ---- Latest release --------------------------------------------------

  const download = document.getElementById("download");
  const note = document.getElementById("release-note");

  function showRelease() {
    if (release === "missing") {
      note.textContent = t("releaseMissing");
    } else if (release) {
      note.textContent = t("releaseVersion")(release.version, release.size);
    }
  }

  fetch(`https://api.github.com/repos/${REPO}/releases/latest`, {
    headers: { Accept: "application/vnd.github+json" },
  })
    .then((response) => {
      if (response.status === 404) return null;
      if (!response.ok) throw new Error(response.statusText);
      return response.json();
    })
    .then((data) => {
      const asset = data?.assets?.find((a) => a.name === "Alternate-Xcode-macOS.dmg");
      if (!data || !asset) {
        release = "missing";
        download.href = RELEASES;
      } else {
        const megabytes = Math.round(asset.size / 1e6);
        release = { version: data.tag_name.replace(/^v/, ""), size: `${megabytes} MB` };
        download.href = asset.browser_download_url;
      }
      showRelease();
    })
    .catch(() => {
      // Offline or rate limited: keep the direct link to the latest release.
    });

  // ---- Copy buttons ----------------------------------------------------

  for (const button of document.querySelectorAll("[data-copy]")) {
    button.addEventListener("click", async () => {
      const text = document.getElementById(button.dataset.copy).textContent;
      try {
        await navigator.clipboard.writeText(text);
        button.textContent = t("copied");
        setTimeout(() => (button.textContent = t("copy")), 1600);
      } catch {
        getSelection().selectAllChildren(document.getElementById(button.dataset.copy));
      }
    });
  }

  // ---- Start -----------------------------------------------------------

  const saved = localStorage.getItem("lang");
  const preferred = saved || (navigator.language.toLowerCase().startsWith("vi") ? "vi" : "en");
  if (preferred === "en") applyLanguage("en");
  fit(titleInput);
  fit(subtitleInput);
  render();
})();
