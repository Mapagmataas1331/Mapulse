/* Mapulse site. No dependencies, nothing runs while the tab is hidden or an effect is off screen. */
(function () {
  "use strict";
  var root = document.documentElement;
  var reduce = window.matchMedia && matchMedia("(prefers-reduced-motion: reduce)").matches;
  var $ = function (s, c) { return (c || document).querySelector(s); };
  var $$ = function (s, c) { return Array.prototype.slice.call((c || document).querySelectorAll(s)); };

  /* ── theme: same cookie as the other ma.cyou sites ── */
  function readTheme() {
    var m = ("; " + document.cookie).split("; ma.theme=");
    try { if (m.length > 1) return JSON.parse(decodeURIComponent(m[1].split(";")[0])) || {}; } catch (e) {}
    try { return JSON.parse(localStorage.getItem("ma.theme") || "{}") || {}; } catch (e) { return {}; }
  }
  function writeTheme(mode) {
    var s = readTheme(); s.mode = mode;
    var v = JSON.stringify(s);
    try { localStorage.setItem("ma.theme", v); } catch (e) {}
    var host = location.hostname, attrs = ["Path=/", "Max-Age=" + 400 * 86400, "SameSite=Lax"];
    if (host === "ma.cyou" || /\.ma\.cyou$/.test(host)) attrs.push("Domain=ma.cyou");
    if (location.protocol === "https:") attrs.push("Secure");
    document.cookie = "ma.theme=" + encodeURIComponent(v) + "; " + attrs.join("; ");
  }
  var themeBtn = $("#theme");
  function themeLabel() {
    var next = root.classList.contains("dark") ? "light" : "dark";
    themeBtn.setAttribute("aria-label", "Switch to " + next + " theme");
    themeBtn.title = "Switch to " + next + " theme";
  }
  themeBtn.addEventListener("click", function () {
    var dark = !root.classList.contains("dark");
    root.classList.toggle("dark", dark);
    writeTheme(dark ? "dark" : "light");
    themeLabel();
  });
  themeLabel();

  /* ── reveal on scroll ── */
  var reveals = $$(".reveal");
  if ("IntersectionObserver" in window && !reduce) {
    var io = new IntersectionObserver(function (es) {
      es.forEach(function (e) { if (e.isIntersecting) { e.target.classList.add("in"); io.unobserve(e.target); } });
    }, { rootMargin: "0px 0px -8% 0px", threshold: 0.08 });
    reveals.forEach(function (el, i) { el.style.transitionDelay = (i % 3) * 60 + "ms"; io.observe(el); });
  } else {
    reveals.forEach(function (el) { el.classList.add("in"); });
  }

  /* ── fans: the same rule as the app. One turn takes 1800/rpm seconds (rpm / 30, slowed down). ── */
  var BLADES = 7, NS = "http://www.w3.org/2000/svg";
  function fanSvg() {
    var b = "", i;
    for (i = 0; i < BLADES; i++) {
      b += '<path d="M-2 -6 C 7 -9 20 -12 27 -22 C 32 -30 31 -38 26 -42 C 14 -42 2 -30 -2 -6Z" transform="rotate(' + (i * 360 / BLADES).toFixed(2) + ')"/>';
    }
    return '<svg viewBox="-50 -50 100 100" aria-hidden="true"><circle r="47" fill="currentColor" fill-opacity=".1" stroke="currentColor" stroke-opacity=".35" stroke-width="2.5"/>' +
      '<g class="blades" fill="currentColor">' + b + '</g><circle r="6.5" fill="currentColor"/><circle r="2.4" fill="var(--bg)"/></svg>';
  }
  var fans = $$("[data-fan]").map(function (el) {
    el.innerHTML = fanSvg();
    var rpm = parseFloat(el.getAttribute("data-rpm")) || 0;
    if (rpm === 0) el.style.color = "var(--fg-muted)";
    else if (el.id !== "bigfan") el.style.color = rpm < 1000 ? "var(--ok)" : "oklch(0.84 0.16 105)";
    return { el: el, g: $(".blades", el), angle: Math.random() * 360, rpm: rpm, shown: rpm, big: el.id === "bigfan" };
  });
  var bigfan = fans.filter(function (f) { return f.big; })[0];
  var slider = $("#rpm"), rpmVal = $("#rpm-val"), rpmTurn = $("#rpm-turn");
  function paintRpm() {
    var v = +slider.value; bigfan.rpm = v; rpmVal.textContent = v;
    rpmTurn.textContent = v < 1 ? "standing still" : "one turn every " + (1800 / v).toFixed(v >= 1800 ? 2 : 1).replace(/\.0$/, "") + " s";
    bigfan.el.style.color = v < 1 ? "var(--fg-muted)" : v < 1400 ? "var(--ok)" : v < 2200 ? "oklch(0.84 0.16 105)" : "var(--warn)";
    if (v >= 2600) bigfan.el.style.color = "var(--danger)";
    paintFans();
    if (!reduce) wake();
  }
  function paintFans() { fans.forEach(function (f) { f.g.setAttribute("transform", "rotate(" + f.angle.toFixed(1) + ")"); }); }
  var running = false, last = 0, onScreen = true;
  function frame(t) {
    var dt = Math.min(.1, (t - last) / 1000); last = t;
    var busy = false;
    fans.forEach(function (f) {
      f.shown += (f.rpm - f.shown) * Math.min(1, dt * 3.5);        /* spin up and down smoothly */
      if (Math.abs(f.rpm - f.shown) < .5) f.shown = f.rpm; else busy = true;
      var turnsPerSec = f.shown / 1800;
      f.angle = (f.angle + Math.min(turnsPerSec, 1.2) * 360 * dt) % 360;   /* cap so it never looks like it runs backwards */
      if (f.shown > 0) busy = true;
    });
    paintFans();
    if (busy && onScreen && !document.hidden) requestAnimationFrame(frame); else running = false;
  }
  function wake() { if (!running && onScreen && !document.hidden) { running = true; last = performance.now(); requestAnimationFrame(frame); } }
  slider.addEventListener("input", paintRpm);
  paintRpm();
  if ("IntersectionObserver" in window) {
    new IntersectionObserver(function (es) { onScreen = es.some(function (e) { return e.isIntersecting; }); if (onScreen && !reduce) wake(); }, { rootMargin: "100px" }).observe($("#fans"));
  }
  document.addEventListener("visibilitychange", function () { if (!document.hidden && !reduce) wake(); });
  if (reduce) { rpmTurn.textContent += " (animation off: reduced motion)"; } else { wake(); }

  /* ── preset gallery ── */
  var P = [
    { img: "preset-dashboard", w: 760, h: 500, t: "Dashboard", d: "Everything at a glance: CPU, GPU, memory, fans, network, disks, temperatures, clock and system info.", l: ["The default layout", "Rings, per-thread bars and sparklines", "Good on a second monitor"] },
    { img: "preset-overclocker", w: 620, h: 400, t: "Overclocker", d: "Compact and dense, for builders and tuners: per-core load, clocks, voltage, power, VRAM and a total power estimate.", l: ["CPU and GPU detail tiles", "Power draw per part and in total", "Power limit and P-state at a glance"] },
    { img: "preset-cooling", w: 820, h: 540, t: "Fans & cooling", d: "Big spinning fans next to the temperatures they keep in check. Water pumps get their own impeller.", l: ["Fan icons at real speed", "CPU, GPU and board temperatures", "Pump stopped turns red"] },
    { img: "preset-oled", w: 1000, h: 640, t: "OLED desktop", d: "Pure black with no tile borders, pixel shift and idle dimming, made to sit on an OLED monitor all day.", l: ["Unused pixels fully off", "Pixel shift along a small orbit", "Dims and fades titles when you're away"] },
    { img: "preset-widget", w: 780, h: 220, t: "Minimal widget", d: "One slim strip with load and temperature and nothing else. Works well transparent over a wallpaper.", l: ["Tiny footprint on screen", "Transparent or borderless", "Pin to the desktop"] },
    { img: "preset-gamer", w: 300, h: 600, t: "Gamer overlay", d: "A narrow, calm column for the edge of your screen: CPU, GPU and memory, nothing to distract.", l: ["Always on top and click-through", "Reads at a glance", "Zero cost while hidden"] },
    { img: "preset-ups", w: 640, h: 400, t: "UPS", d: "Your UPS next to your PC: voltages, load, battery and runtime estimate, with total power beside it.", l: ["Megatec/Voltronic over USB, no driver", "Alerts on battery and low battery", "CSV log for before-and-after comparisons"] }
  ];
  var chips = $$("#chips .chip"), gImg = $("#g-img"), gTitle = $("#g-title"), gText = $("#g-text"), gList = $("#g-list");
  P.forEach(function (p) { p.src = "/images/" + p.img + ".webp"; });
  function show(i) {
    var p = P[i];
    chips.forEach(function (c, k) { c.setAttribute("aria-pressed", k === i ? "true" : "false"); });
    gImg.classList.add("swap");
    var probe = new Image();
    probe.onload = probe.onerror = function () {
      gImg.src = p.src; gImg.width = p.w; gImg.height = p.h; gImg.alt = "The " + p.t + " preset.";
      gImg.classList.remove("swap");
    };
    probe.src = p.src;
    gTitle.textContent = p.t; gText.textContent = p.d;
    gList.innerHTML = ""; p.l.forEach(function (s) { var li = document.createElement("li"); li.textContent = s; gList.appendChild(li); });
  }
  chips.forEach(function (c) {
    c.addEventListener("click", function () { show(+c.getAttribute("data-i")); });
    c.addEventListener("pointerenter", function () { new Image().src = P[+c.getAttribute("data-i")].src; }, { once: true });
  });
  show(0);

  /* ── FAQ deep links ── */
  function openFromHash() {
    var el = location.hash && document.getElementById(location.hash.slice(1));
    if (el && el.tagName === "DETAILS") el.open = true;
  }
  addEventListener("hashchange", openFromHash); openFromHash();

  /* ── download card, driven by the latest GitHub release (like PocketCam's site) ── */
  var REPO = "Mapagmataas1331/Mapulse", ZIP = "Mapulse-windows-x64.zip";
  var dl = $("#download"), btn = $("#dl-btn");
  function fmtSize(n) { return n >= 1048576 ? (n / 1048576).toFixed(1) + " MB" : Math.max(1, Math.round(n / 1024)) + " KB"; }
  function fmtDate(s) { var d = new Date(s); return isNaN(d) ? s : d.toLocaleDateString("en", { year: "numeric", month: "long", day: "numeric" }); }
  fetch("https://api.github.com/repos/" + REPO + "/releases/latest", { headers: { Accept: "application/vnd.github+json" } }).then(function (r) { return r.ok ? r.json() : Promise.reject(r.status); }).then(function (m) {
    var a = (m.assets || []).filter(function (x) { return x.name === ZIP; })[0];
    if (!m.tag_name || !a) return;
    var ver = m.tag_name.replace(/^v/, ""), sha = (a.digest || "").replace(/^sha256:/, "");
    dl.setAttribute("data-state", "released");
    btn.href = "https://github.com/" + REPO + "/releases/latest/download/" + ZIP; btn.removeAttribute("aria-disabled");
    $("#dl-label").textContent = "Download Mapulse " + ver;
    var v = $("#dl-ver"); v.innerHTML = ""; var l = document.createElement("a"); l.href = m.html_url; l.textContent = "v" + ver + " · release notes"; v.appendChild(l);
    if (m.published_at) $("#dl-date").textContent = fmtDate(m.published_at);
    if (a.size) $("#dl-size").textContent = fmtSize(a.size);
    if (/^[0-9a-f]{64}$/.test(sha)) {
      $("#dl-sha").textContent = sha;
      var cp = $("#dl-copy"); cp.hidden = false;
      cp.addEventListener("click", function () { navigator.clipboard && navigator.clipboard.writeText(sha).then(function () { cp.textContent = "Copied"; setTimeout(function () { cp.textContent = "Copy"; }, 1500); }); });
    }
    $("#eyebrow").textContent = "v" + ver + " · Windows and Linux hardware monitor";
  }).catch(function (status) {
    /* API rate limit or offline: the stable link still works once a release exists */
    if (status === 404) return;
    dl.setAttribute("data-state", "released");
    btn.href = "https://github.com/" + REPO + "/releases/latest/download/" + ZIP; btn.removeAttribute("aria-disabled");
    $("#dl-label").textContent = "Download Mapulse";
  });
})();
