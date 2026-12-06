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

  /* ── download: OS-aware CTA, release metadata, platform cards ── */
  var REPO = "Mapagmataas1331/Mapulse";
  var DL_BASE = "https://github.com/" + REPO + "/releases/latest/download/";
  var API = "https://api.github.com/repos/" + REPO + "/releases/latest";
  var CACHE_KEY = "mapulse.release.v1";
  var ZIP = "Mapulse-windows-x64.zip";
  var TGZ_X64 = "mapulse-linux-x86_64.tar.gz";
  var TGZ_ARM = "mapulse-linux-aarch64.tar.gz";

  function fmtSize(n) { return n >= 1048576 ? (n / 1048576).toFixed(1) + " MB" : Math.max(1, Math.round(n / 1024)) + " KB"; }
  function fmtDate(s) { var d = new Date(s); return isNaN(d) ? s : d.toLocaleDateString("en", { year: "numeric", month: "long", day: "numeric" }); }

  function detectClient() {
    var ua = navigator.userAgent || "";
    var plat = navigator.platform || "";
    var uaData = navigator.userAgentData;
    var os = "other";
    var arch = "";
    var mobile = false;
    var platformStr = "";

    if (uaData && uaData.platform) {
      platformStr = String(uaData.platform).toLowerCase();
      mobile = !!uaData.mobile;
    }

    if (!mobile) {
      if (/android|iphone|ipad|ipod|windows phone/i.test(ua) && !/windows nt/i.test(ua)) mobile = true;
      if (/macintosh/i.test(ua) && navigator.maxTouchPoints > 1) mobile = true;
    }

    function assignOs(p) {
      p = String(p || "").toLowerCase();
      if (/android/.test(p)) { os = "other"; mobile = true; }
      else if (/ios|iphone|ipad|ipod/.test(p)) { os = "other"; mobile = true; }
      else if (/win/.test(p)) os = "windows";
      else if (/mac/.test(p)) os = "other";
      else if (/cros|chrome os/.test(p)) os = "other";
      else if (/linux/.test(p)) os = mobile ? "other" : "linux";
    }

    if (platformStr) assignOs(platformStr);
    else {
      var blob = (plat + " " + ua).toLowerCase();
      if (/android/.test(blob)) { os = "other"; mobile = true; }
      else if (/iphone|ipad|ipod/.test(blob)) { os = "other"; mobile = true; }
      else if (/windows|win32|win64/.test(blob)) os = "windows";
      else if (/mac os|macintosh|macintel/.test(blob)) os = "other";
      else if (/cros/.test(blob)) os = "other";
      else if (/linux/.test(blob)) os = mobile ? "other" : "linux";
    }

    var hint = (plat + " " + ua).toLowerCase();
    if (/aarch64|arm64|armv8/.test(hint)) arch = "arm64";
    else if (/x86_64|amd64|win64|wow64|x64/.test(hint) && !/arm/.test(hint)) arch = "x86_64";

    return { os: os, arch: arch, mobile: mobile, uaData: uaData };
  }

  function refineClient(client, done) {
    var uaData = client.uaData;
    if (!uaData || typeof uaData.getHighEntropyValues !== "function") { done(client); return; }
    uaData.getHighEntropyValues(["architecture", "bitness", "platform", "mobile"]).then(function (h) {
      if (h.mobile) client.mobile = true;
      if (h.platform) {
        var p = String(h.platform).toLowerCase();
        if (/android|ios/.test(p)) { client.os = "other"; client.mobile = true; }
        else if (/cros|mac/.test(p)) client.os = "other";
        else if (/win/.test(p)) client.os = "windows";
        else if (/linux/.test(p)) client.os = client.mobile ? "other" : "linux";
      }
      if (h.architecture) {
        var a = String(h.architecture).toLowerCase();
        if (a === "arm" || a === "arm64" || a === "aarch64") client.arch = "arm64";
        else if (a === "x86" || a === "x86_64") client.arch = h.bitness === "32" ? "x86" : "x86_64";
      }
      done(client);
    }, function () { done(client); });
  }

  function applyClient(client) {
    var hero = $("#hero-dl");
    var label = $("#hero-dl-label");
    if (!hero || !label) return;

    var guideWin = $("#guide-win");
    var guideLinux = $("#guide-linux");
    var archX64 = $("#arch-x64");
    var archArm = $("#arch-arm");
    var winCard = $('[data-os="windows"]');
    var linCard = $('[data-os="linux"]');
    if (winCard) winCard.classList.remove("is-suggested");
    if (linCard) linCard.classList.remove("is-suggested");

    if (client.mobile || client.os === "other") {
      hero.href = "#download";
      label.textContent = "Download";
      return;
    }

    if (client.os === "windows") {
      hero.href = DL_BASE + ZIP;
      label.textContent = "Download for Windows";
      if (winCard) winCard.classList.add("is-suggested");
      if (guideWin) guideWin.checked = true;
      return;
    }

    if (client.os === "linux") {
      if (linCard) linCard.classList.add("is-suggested");
      if (guideLinux) guideLinux.checked = true;
      var known = client.arch === "arm64" || client.arch === "x86_64";
      if (!known) {
        hero.href = "#dl-linux";
        label.textContent = "Download for Linux";
        return;
      }
      var arm = client.arch === "arm64";
      hero.href = DL_BASE + (arm ? TGZ_ARM : TGZ_X64);
      label.textContent = arm ? "Download for Linux (ARM64)" : "Download for Linux (x86_64)";
      if (arm) { if (archArm) archArm.checked = true; }
      else if (archX64) { archX64.checked = true; }
      var btnX = $('[data-asset="' + TGZ_X64 + '"]');
      var btnA = $('[data-asset="' + TGZ_ARM + '"]');
      if (btnX && btnA) {
        btnX.className = "btn " + (arm ? "btn-ghost" : "btn-primary");
        btnA.className = "btn " + (arm ? "btn-primary" : "btn-ghost");
      }
    }
  }

  function parseSums(text) {
    var map = {};
    String(text || "").split(/\r?\n/).forEach(function (line) {
      var m = /^\s*([0-9a-fA-F]{64})\s+\*?(\S+)\s*$/.exec(line);
      if (m) map[m[2].replace(/^.*[\\/]/, "")] = m[1].toLowerCase();
    });
    return map;
  }

  function normalizeRelease(m, sums) {
    var files = {};
    (m.assets || []).forEach(function (a) {
      var sha = (sums && sums[a.name]) || String(a.digest || "").replace(/^sha256:/i, "");
      files[a.name] = {
        size: a.size || 0,
        sha: /^[0-9a-f]{64}$/i.test(sha) ? sha.toLowerCase() : "",
        url: a.browser_download_url || (DL_BASE + a.name)
      };
    });
    return {
      tag: m.tag_name || "",
      ver: String(m.tag_name || "").replace(/^v/, ""),
      date: m.published_at || "",
      html: m.html_url || ("https://github.com/" + REPO + "/releases/latest"),
      files: files
    };
  }

  function fillRelease(info) {
    if (!info || !info.ver) return;
    $$("[data-dl-ver]").forEach(function (el) {
      el.innerHTML = "";
      var l = document.createElement("a");
      l.href = info.html;
      l.textContent = "v" + info.ver + " · release notes";
      el.appendChild(l);
    });
    if (info.date) {
      var when = fmtDate(info.date);
      $$("[data-dl-date]").forEach(function (el) { el.textContent = "Released " + when; });
    }
    $$("[data-file]").forEach(function (li) {
      var f = info.files[li.getAttribute("data-file")];
      if (!f) return;
      var sizeEl = $("[data-size]", li);
      if (sizeEl && f.size) sizeEl.textContent = fmtSize(f.size);
      var shaEl = $("[data-sha]", li);
      var row = $(".dl-hash", li);
      var btn = $("[data-copy-sha]", li);
      if (shaEl && f.sha) {
        shaEl.textContent = f.sha;
        if (row) row.hidden = false;
        if (btn) btn.hidden = false;
      }
    });
    var eye = $("#eyebrow");
    if (eye) eye.textContent = "v" + info.ver + " · Windows and Linux hardware monitor";
  }

  var dlRoot = $("#download");
  if (dlRoot) {
    dlRoot.addEventListener("click", function (e) {
      var shaBtn = e.target.closest("[data-copy-sha]");
      if (shaBtn) {
        var code = shaBtn.parentNode && shaBtn.parentNode.querySelector("[data-sha]");
        var text = code ? code.textContent : "";
        if (text && navigator.clipboard) {
          navigator.clipboard.writeText(text).then(function () {
            shaBtn.textContent = "Copied";
            setTimeout(function () { shaBtn.textContent = "Copy"; }, 1500);
          });
        }
        return;
      }
      var cmdBtn = e.target.closest("[data-copy-cmd]");
      if (cmdBtn) {
        var target = document.getElementById(cmdBtn.getAttribute("data-copy-cmd"));
        var code = target && target.querySelector("code");
        var text = code ? code.textContent : "";
        if (text && navigator.clipboard) {
          navigator.clipboard.writeText(text).then(function () {
            cmdBtn.textContent = "Copied";
            setTimeout(function () { cmdBtn.textContent = "Copy"; }, 1500);
          });
        }
      }
    });
  }

  var client = detectClient();
  applyClient(client);
  refineClient(client, applyClient);

  try {
    var cached = JSON.parse(sessionStorage.getItem(CACHE_KEY) || "null");
    if (cached && cached.ver && cached.files) fillRelease(cached);
  } catch (e) {}

  fetch(API, { headers: { Accept: "application/vnd.github+json" } }).then(function (r) {
    return r.ok ? r.json() : Promise.reject(r.status);
  }).then(function (m) {
    if (!m || !m.tag_name) return Promise.reject(0);
    var sumsAsset = (m.assets || []).filter(function (x) { return x.name === "SHA256SUMS"; })[0];
    var sumsUrl = (sumsAsset && sumsAsset.browser_download_url) || (DL_BASE + "SHA256SUMS");
    return fetch(sumsUrl).then(function (r) { return r.ok ? r.text() : ""; }).catch(function () { return ""; }).then(function (text) {
      var info = normalizeRelease(m, parseSums(text));
      try { sessionStorage.setItem(CACHE_KEY, JSON.stringify(info)); } catch (e) {}
      fillRelease(info);
    });
  }).catch(function () {
    /* API rate limit or offline: stable latest/download links in the markup still work */
  });
})();
