/* Noctis card for bootybay.quest: three pieces for app.js (written against v=50). */

/* 1. LOGOS: add after `jumpship`. Uses animations styles.css already has. */
    noctis: `<svg viewBox="0 0 240 240" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
  <defs>
    <radialGradient id="ncSky__UID__" cx=".5" cy=".35" r=".75"><stop offset="0" stop-color="#12264f"/><stop offset="1" stop-color="#03060f"/></radialGradient>
    <linearGradient id="ncBack__UID__" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#6ea2ff"/><stop offset="1" stop-color="#2f62d8"/></linearGradient>
    <linearGradient id="ncFront__UID__" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#2450b8"/><stop offset="1" stop-color="#0a1a4a"/></linearGradient>
    <linearGradient id="ncRim__UID__" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#cfe0ff"/><stop offset=".45" stop-color="#3a6be0"/><stop offset="1" stop-color="#081638"/></linearGradient>
    <radialGradient id="ncHalo__UID__"><stop offset="0" stop-color="#9cc0ff" stop-opacity=".6"/><stop offset="1" stop-color="#9cc0ff" stop-opacity="0"/></radialGradient>
    <clipPath id="ncClip__UID__"><circle cx="120" cy="120" r="97"/></clipPath>
  </defs>
  <circle cx="120" cy="125" r="104" fill="#000" opacity=".35"/>
  <circle cx="120" cy="120" r="104" fill="url(#ncSky__UID__)"/>
  <g clip-path="url(#ncClip__UID__)">
    <path d="M52 66h.01M84 42h.01M176 50h.01M196 88h.01M40 104h.01M150 34h.01" stroke="#dce9ff" stroke-width="3.5" stroke-linecap="round" opacity=".7"/>
    <path class="lg-blink" d="M118 46h.01M204 112h.01M60 86h.01" stroke="#fff" stroke-width="4.5" stroke-linecap="round"/>
    <rect x="0" y="186" width="240" height="60" fill="#06142f"/>
    <path class="lg-sea" d="M10 190Q24 184 38 190T66 190T94 190T122 190T150 190T178 190T206 190T234 190" fill="none" stroke="#5b8cff" stroke-width="2.4" opacity=".65"/>
    <path d="M10 205Q24 200 38 205T66 205T94 205T122 205T150 205T178 205T206 205T234 205" fill="none" stroke="#5b8cff" stroke-width="1.6" opacity=".3"/>
  </g>
  <path d="M58 82Q58 70 70 70H98Q104 70 108 75L114 82H170Q182 82 182 94V110H58Z" fill="url(#ncBack__UID__)"/>
  <rect x="54" y="92" width="132" height="86" rx="13" fill="url(#ncFront__UID__)" stroke="#7fa9ff" stroke-opacity=".45" stroke-width="1.5"/>
  <circle class="lg-glow" cx="120" cy="135" r="46" fill="url(#ncHalo__UID__)"/>
  <path d="M112 104A32 32 0 1 0 151 143A26 26 0 0 1 112 104Z" fill="#eef4ff"/>
  <circle cx="120" cy="120" r="101" fill="none" stroke="#02060d" stroke-width="13" opacity=".55"/>
  <circle cx="120" cy="120" r="103" fill="none" stroke="url(#ncRim__UID__)" stroke-width="10"/>
  <circle cx="120" cy="120" r="107.5" fill="none" stroke="#fff" stroke-width="1" opacity=".3"/>
  <circle cx="120" cy="120" r="97.5" fill="none" stroke="#000" stroke-width="1.5" opacity=".6"/>
  <path d="M38 92A86 86 0 0 1 104 36A110 110 0 0 0 38 92Z" fill="#fff" opacity=".13"/>
</svg>`,

/* 2. SCENES: add after the `corsaircast` / `drydock` line. */
    noctis:       ["aurora",  "#4f86ff", "#8b7bff"],

/* 3. PROJECTS: add before the DRYDOCK comment. */
    {
      id: "noctis", name: "Noctis", caseId: "#BB-27",
      wanted: "Wanted: for mutiny against Explorer", cat: "SYSTEM",
      classification: "Free: file manager, task manager and control panel", status: "live", hours: 80, logo: "noctis",
      desc: "One dark deck to run your whole PC from. Noctis is a file manager with tabs, two panes side by side, previews, ZIP and a Recycle Bin of its own. The Task Manager is built in, with CPU, memory and GPU always in sight. So is the Control Panel: sound, screen, Wi-Fi, devices, printers, disks, updates, privacy, accounts and more, on pages inside Noctis instead of a dozen Windows windows. Tick one box in the installer to open your folders in Noctis instead of File Explorer, and untick it any time to go back. Written from scratch in Rust, in black and midnight blue. No account, no telemetry. Open source (Apache 2.0).",
      guide: "https://github.com/Succuby/noctis#readme",
      route: "https://github.com/Succuby/noctis/releases/download/v0.1.0/Noctis-Setup.exe", module: "download", download: "Noctis-Setup.exe",
      note: "Windows 11 · Installer · 19 MB · No admin to install · Young, test on your own PC · Unsigned, Windows may warn"
    },
