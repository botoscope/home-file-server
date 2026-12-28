// Own icon set, inline SVG on a 24x24 grid. Colours come from CSS
// (currentColor), so one drawing serves the light and the dark theme.
'use strict';

const ICONS = (function () {
  const HEAD = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" ';

  // Interface icons: plain outlines.
  function ui(body) {
    return HEAD + 'stroke-width="1.8">' + body + '</svg>';
  }

  // File type icons: a sheet with a folded corner and a glyph on it.
  function sheet(glyph, outline) {
    return HEAD + 'stroke-width="1.5">' +
      '<path d="M6.5 2.5h8l5 5v13a1 1 0 0 1-1 1h-12a1 1 0 0 1-1-1v-17a1 1 0 0 1 1-1z" fill="currentColor" fill-opacity=".12"' + (outline || '') + '/>' +
      '<path d="M14.5 2.5v5h5"/>' + glyph + '</svg>';
  }

  const FOLDER = 'M3 6.5A1.5 1.5 0 0 1 4.5 5h4.3a1.5 1.5 0 0 1 1.1.5l1.3 1.4a1.5 1.5 0 0 0 1.1.5h7.2A1.5 1.5 0 0 1 21 8.9v9.6a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 18.5z';
  const FOLDER_OUTLINE = '<path d="M3 7a2 2 0 0 1 2-2h4l2 2.5h8a2 2 0 0 1 2 2V18a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>';
  const DOT = ' fill="currentColor" stroke="none"/>';

  return {
    // ---- file types
    t_folder: HEAD + 'stroke-width="1.5"><path d="' + FOLDER + '" fill="currentColor" fill-opacity=".22"/></svg>',
    t_image: sheet('<circle cx="9.7" cy="11.7" r="1.2"/><path d="M7.5 18.5l3.2-3.6 2.1 2.2 1.8-2 2.9 3.4"/>'),
    t_video: sheet('<path d="M10 11.2v6.6l5.4-3.3z" fill="currentColor"/>'),
    t_audio: sheet('<path d="M11.2 17.4v-6.2l4.6-1.1v5.9"/><circle cx="9.9" cy="17.4" r="1.3"' + DOT + '<circle cx="14.5" cy="16" r="1.3"' + DOT),
    t_text: sheet('<path d="M8.5 11.5h7M8.5 14.5h7M8.5 17.5h4.5"/>'),
    t_pdf: sheet('<rect x="2.5" y="11.5" width="13.5" height="7" rx="1.5"' + DOT +
      '<text x="9.25" y="16.9" text-anchor="middle" font-family="Arial, Helvetica, sans-serif" font-size="5.2" font-weight="700" fill="#fff" stroke="none">PDF</text>'),
    t_doc: sheet('<path d="M8.5 11.2h7" stroke-width="2.4"/><path d="M8.5 14.6h7M8.5 17.6h7"/>'),
    t_sheet: sheet('<path d="M8 11h8.5v7.5H8zM8 14.75h8.5M12.25 11v7.5"/>'),
    t_archive: sheet('<path d="M11 3.4v1.4M11 7v1.4M11 10.6V12"/><rect x="9.5" y="14" width="3" height="4.2" rx=".9"/>'),
    t_code: sheet('<path d="M10.6 11.8L8 14.7l2.6 2.9M13.9 11.8l2.6 2.9-2.6 2.9"/>'),
    t_unknown: sheet('<path d="M10.2 12.6a2 2 0 1 1 2.9 1.8c-.7.4-1.1.9-1.1 1.7"/><path d="M12 18.6v.1"/>', ' stroke-dasharray="2.2 2"'),

    // ---- interface
    logo: HEAD + 'stroke-width="1.5"><path d="' + FOLDER + '" fill="currentColor" stroke="none"/></svg>',
    upload: ui('<path d="M12 16V4M7 9l5-5 5 5M5 20h14"/>'),
    download: ui('<path d="M12 4v12M7 11l5 5 5-5M5 20h14"/>'),
    folder_plus: ui(FOLDER_OUTLINE + '<path d="M12 11v5M9.5 13.5h5"/>'),
    move: ui(FOLDER_OUTLINE + '<path d="M9 13.5h6M12.5 11l2.5 2.5-2.5 2.5"/>'),
    more: ui('<circle cx="12" cy="5.5" r="1.5"' + DOT + '<circle cx="12" cy="12" r="1.5"' + DOT + '<circle cx="12" cy="18.5" r="1.5"' + DOT),
    close: ui('<path d="M6 6l12 12M18 6L6 18"/>'),
    search: ui('<circle cx="11" cy="11" r="6.5"/><path d="M16 16l4.5 4.5"/>'),
    grip: ui('<circle cx="9" cy="6" r="1.5"' + DOT + '<circle cx="15" cy="6" r="1.5"' + DOT + '<circle cx="9" cy="12" r="1.5"' + DOT +
      '<circle cx="15" cy="12" r="1.5"' + DOT + '<circle cx="9" cy="18" r="1.5"' + DOT + '<circle cx="15" cy="18" r="1.5"' + DOT),
    tree: ui('<path d="M5 3.5v13a2 2 0 0 0 2 2h5M5 8.5h7"/><rect x="12" y="6" width="8" height="5" rx="1.2"/><rect x="12" y="16" width="8" height="5" rx="1.2"/>'),
    plus_box: ui('<rect x="4.5" y="4.5" width="15" height="15" rx="2.5"/><path d="M12 8.5v7M8.5 12h7"/>'),
    minus_box: ui('<rect x="4.5" y="4.5" width="15" height="15" rx="2.5"/><path d="M8.5 12h7"/>'),
    lock: ui('<rect x="5.5" y="10.5" width="13" height="9.5" rx="2"/><path d="M8.5 10.5V8a3.5 3.5 0 0 1 7 0v2.5"/>'),
    sort_up: ui('<path d="M12 19V5M6 11l6-6 6 6"/>'),
    sort_down: ui('<path d="M12 5v14M6 13l6 6 6-6"/>'),
    play: ui('<path d="M8.5 5.5v13l10-6.5z" fill="currentColor"/>'),
    pause: ui('<path d="M8.5 5.5v13M15.5 5.5v13" stroke-width="3"/>'),
    skip_prev: ui('<path d="M18 6.5v11l-8-5.5z" fill="currentColor"/><path d="M6.5 6.5v11"/>'),
    skip_next: ui('<path d="M6 6.5v11l8-5.5z" fill="currentColor"/><path d="M17.5 6.5v11"/>'),
    edit: ui('<path d="M4 20l1-4L15.5 5.5a2.1 2.1 0 0 1 3 3L8 19z"/><path d="M13.5 7.5l3 3"/>'),
    trash: ui('<path d="M4 7h16M10 7V4.5h4V7M6.5 7l1 13h9l1-13M10 11v5.5M14 11v5.5"/>'),
    info: ui('<circle cx="12" cy="12" r="9"/><path d="M12 11v6M12 7.5v.1"/>'),
    link: ui('<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1"/><path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>'),
    home: ui('<path d="M4 11l8-7 8 7M6 9.5V20h12V9.5"/>'),
    user: ui('<circle cx="12" cy="8" r="3.5"/><path d="M5 20a7 7 0 0 1 14 0"/>'),
    log: ui('<path d="M8 6h12M8 12h12M8 18h12M4 6h.1M4 12h.1M4 18h.1"/>'),
    settings: ui('<path d="M4 7h9M17 7h3M4 12h3M11 12h9M4 17h11M19 17h1"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="12" r="2"/><circle cx="17" cy="17" r="2"/>'),
    gear: ui('<circle cx="12" cy="12" r="2.4"/><circle cx="12" cy="12" r="6.3"/><path stroke-width="3.4" stroke-linecap="butt" d="M12 2.2v2.6M12 19.2v2.6M2.2 12h2.6M19.2 12h2.6M5.07 5.07l1.84 1.84M17.09 17.09l1.84 1.84M5.07 18.93l1.84-1.84M17.09 6.91l1.84-1.84"/>'),
    check: ui('<path d="M5 12.5l4.5 4.5L19 7.5"/>'),
    chev_right: ui('<path d="M9 6l6 6-6 6"/>'),
    chev_left: ui('<path d="M15 6l-6 6 6 6"/>'),
    chev_down: ui('<path d="M6 9l6 6 6-6"/>'),
    logout: ui('<path d="M9 4H6a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h3M14 8l4 4-4 4M18 12H9"/>'),
    plus: ui('<path d="M12 5v14M5 12h14"/>'),
    copy: ui('<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h9"/>'),
    key: ui('<circle cx="8" cy="15.5" r="3.5"/><path d="M10.6 13L19.5 4.1M15.5 8l2.6 2.6M18 5.5l2 2"/>'),
    open: ui('<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="2.8"/>'),
  };
})();
