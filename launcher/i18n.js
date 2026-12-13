// The launcher's languages: English is written in the page and in app.js; this translates what is drawn, text node
// by text node (and placeholder and title attributes), when the text is one of the phrases below. What app.js draws
// later is translated as it comes (a MutationObserver), so app.js needs no change for a new phrase or language.
// Server names, addresses and other data are never translated: the server list (#rows) and anything marked
// data-no-i18n are left alone. The language: Settings > Language (config.ini `language`), else Windows' language.
// A new language: one more table below, and its code in OPTS.language (app.js) and check_setting (cli/src/window.rs).
(function () {
  const T = {
    ro: {
      'Servers': 'Servere', 'Favorites': 'Favorite', 'Recent': 'Recente', 'My server': 'Serverul meu', 'Settings': 'Setări',
      'profile ▾': 'profil ▾', 'Player': 'Jucător',
      'Search by name or resource': 'Caută după nume sau resursă', 'Direct connect': 'Conectare directă', 'Host server': 'Găzduiește un server',
      'Set up and run a VI:MP server on this PC': 'Configurează și pornește un server VI:MP pe acest PC',
      'Refresh': 'Reîmprospătează', '+ Add server': '+ Adaugă server', 'Add a server by its IP or host name': 'Adaugă un server după IP sau nume',
      'Ask every server again: the public list, this PC, the local network and the ones you added': 'Întreabă din nou toate serverele: lista publică, acest PC, rețeaua locală și cele adăugate de tine',
      'IP or host': 'IP sau nume', 'Port': 'Port', 'Name': 'Nume', 'Optional': 'Opțional', 'Add': 'Adaugă', 'Cancel': 'Anulează',
      'Server': 'Server', 'Mode': 'Mod', 'Players': 'Jucători', 'Ping': 'Ping',
      'Connect': 'Conectează-te', 'Join': 'Intră', 'Remove': 'Șterge', 'Save': 'Salvează', 'Browse': 'Răsfoiește', 'Check now': 'Verifică acum',
      'Profile': 'Profil', 'Game': 'Joc', 'Language': 'Limbă', 'Game folder': 'Folderul jocului', 'Build': 'Varianta',
      'Graphics and controls': 'Grafică și control', 'Resolution': 'Rezoluție', 'Upscaler': 'Upscaler', 'Upscaler quality': 'Calitatea upscalerului',
      'Frame generation': 'Generare de cadre', 'Controls': 'Control', 'Intro movies': 'Filmele de la început', 'Updates': 'Actualizări',
      'New versions': 'Versiuni noi', 'Channel': 'Canal', 'Version': 'Versiune', 'In game': 'În joc',
      'Microphone and speakers': 'Microfon și boxe', 'Microphone': 'Microfon', 'Speakers or headphones': 'Boxe sau căști',
      'Microphone test': 'Test microfon', 'Speakers test': 'Test boxe', 'Test': 'Testează', 'Stop': 'Oprește', 'Play': 'Redă',
      'Shown over your head and in the player list.': 'Apare deasupra capului tău și în lista de jucători.',
      'The language of this window. Automatic: Windows\' language, else English.': 'Limba acestei ferestre. Automat: limba din Windows, altfel engleza.',
      'Automatic (Windows)': 'Automat (Windows)', "The game's default": 'Cea a jocului', 'Off': 'Oprit', 'On': 'Pornit',
      'Mouse and keyboard': 'Mouse și tastatură', 'Controller': 'Controller', 'Skip': 'Sari peste', 'Play them': 'Rulează-le',
      'Install automatically': 'Instalează automat', 'Tell me first': 'Întreabă-mă înainte', 'Never check': 'Nu verifica niciodată',
      'Stable': 'Stabil', 'Beta (test versions)': 'Beta (versiuni de test)', 'Find it in the folder': 'Găsește-l în folder',
      'Native': 'Nativ', 'Quality': 'Calitate', 'Balanced': 'Echilibrat', 'Performance': 'Performanță', 'Ultra performance': 'Ultra performanță',
      'Needs DLSS or FSR.': 'Are nevoie de DLSS sau FSR.', 'Where your voice comes from.': 'De unde vine vocea ta.',
      "Where the others' voices play.": 'Unde se aud vocile celorlalți.', 'Windows default': 'Implicit din Windows',
      'Hear yourself (use headphones)': 'Auzi-te pe tine (folosește căști)', 'Public': 'Publice', 'Local network': 'Rețea locală',
      'This PC': 'Acest PC', 'Added': 'Adăugate', 'All': 'Toate', 'Locked': 'Cu parolă', 'Not full': 'Neplin', 'Has players': 'Are jucători',
      'Start': 'Pornește', 'Save & start': 'Salvează și pornește', 'Running': 'Pornit', 'Stopped': 'Oprit', 'Restart': 'Repornește',
      'Install': 'Instalează', 'Later': 'Mai târziu', 'Update': 'Actualizează', 'Password': 'Parolă', 'Description': 'Descriere',
      'Resources': 'Resurse', 'Max players': 'Jucători maxim', 'Advanced': 'Avansat', 'Close': 'Închide',
    },
    es: {
      'Servers': 'Servidores', 'Favorites': 'Favoritos', 'Recent': 'Recientes', 'My server': 'Mi servidor', 'Settings': 'Ajustes',
      'profile ▾': 'perfil ▾', 'Player': 'Jugador',
      'Search by name or resource': 'Buscar por nombre o recurso', 'Direct connect': 'Conexión directa', 'Host server': 'Alojar servidor',
      'Set up and run a VI:MP server on this PC': 'Configura y ejecuta un servidor VI:MP en este PC',
      'Refresh': 'Actualizar', '+ Add server': '+ Añadir servidor', 'Add a server by its IP or host name': 'Añade un servidor por su IP o nombre',
      'Ask every server again: the public list, this PC, the local network and the ones you added': 'Pregunta de nuevo a todos los servidores: la lista pública, este PC, la red local y los que añadiste',
      'IP or host': 'IP o nombre', 'Port': 'Puerto', 'Name': 'Nombre', 'Optional': 'Opcional', 'Add': 'Añadir', 'Cancel': 'Cancelar',
      'Server': 'Servidor', 'Mode': 'Modo', 'Players': 'Jugadores', 'Ping': 'Ping',
      'Connect': 'Conectar', 'Join': 'Entrar', 'Remove': 'Quitar', 'Save': 'Guardar', 'Browse': 'Examinar', 'Check now': 'Comprobar ahora',
      'Profile': 'Perfil', 'Game': 'Juego', 'Language': 'Idioma', 'Game folder': 'Carpeta del juego', 'Build': 'Versión del juego',
      'Graphics and controls': 'Gráficos y controles', 'Resolution': 'Resolución', 'Upscaler': 'Escalador', 'Upscaler quality': 'Calidad del escalador',
      'Frame generation': 'Generación de fotogramas', 'Controls': 'Controles', 'Intro movies': 'Vídeos de inicio', 'Updates': 'Actualizaciones',
      'New versions': 'Nuevas versiones', 'Channel': 'Canal', 'Version': 'Versión', 'In game': 'En el juego',
      'Microphone and speakers': 'Micrófono y altavoces', 'Microphone': 'Micrófono', 'Speakers or headphones': 'Altavoces o auriculares',
      'Microphone test': 'Prueba de micrófono', 'Speakers test': 'Prueba de altavoces', 'Test': 'Probar', 'Stop': 'Parar', 'Play': 'Reproducir',
      'Shown over your head and in the player list.': 'Se muestra sobre tu cabeza y en la lista de jugadores.',
      'The language of this window. Automatic: Windows\' language, else English.': 'El idioma de esta ventana. Automático: el de Windows, si no inglés.',
      'Automatic (Windows)': 'Automático (Windows)', "The game's default": 'El del juego', 'Off': 'Desactivado', 'On': 'Activado',
      'Mouse and keyboard': 'Ratón y teclado', 'Controller': 'Mando', 'Skip': 'Saltar', 'Play them': 'Reproducirlos',
      'Install automatically': 'Instalar automáticamente', 'Tell me first': 'Avisarme antes', 'Never check': 'No comprobar nunca',
      'Stable': 'Estable', 'Beta (test versions)': 'Beta (versiones de prueba)', 'Find it in the folder': 'Buscarlo en la carpeta',
      'Native': 'Nativa', 'Quality': 'Calidad', 'Balanced': 'Equilibrado', 'Performance': 'Rendimiento', 'Ultra performance': 'Ultra rendimiento',
      'Needs DLSS or FSR.': 'Necesita DLSS o FSR.', 'Where your voice comes from.': 'De dónde sale tu voz.',
      "Where the others' voices play.": 'Dónde suenan las voces de los demás.', 'Windows default': 'Predeterminado de Windows',
      'Hear yourself (use headphones)': 'Escúchate (usa auriculares)', 'Public': 'Públicos', 'Local network': 'Red local',
      'This PC': 'Este PC', 'Added': 'Añadidos', 'All': 'Todos', 'Locked': 'Con contraseña', 'Not full': 'No llenos', 'Has players': 'Con jugadores',
      'Start': 'Iniciar', 'Save & start': 'Guardar e iniciar', 'Running': 'En marcha', 'Stopped': 'Parado', 'Restart': 'Reiniciar',
      'Install': 'Instalar', 'Later': 'Más tarde', 'Update': 'Actualizar', 'Password': 'Contraseña', 'Description': 'Descripción',
      'Resources': 'Recursos', 'Max players': 'Jugadores máximos', 'Advanced': 'Avanzado', 'Close': 'Cerrar',
    },
  };
  const ATTRS = ['placeholder', 'title'];
  const I18N = {
    lang: 'en',
    tables: T,
    // The phrase in the current language (English, the page's own, when there is none).
    t(s) {
      const tab = T[I18N.lang];
      if (!tab || typeof s !== 'string') return s;
      const k = s.trim();
      const v = tab[k];
      return v === undefined ? s : s.replace(k, v);
    },
    skip(el) {
      for (let e = el; e && e !== document; e = e.parentNode)
        if (e.nodeType === 1 && (e.id === 'rows' || e.hasAttribute('data-no-i18n') || e.tagName === 'SCRIPT' || e.tagName === 'STYLE')) return true;
      return false;
    },
    // Every text node and placeholder/title under `root`, translated (each remembers its English).
    apply(root) {
      if (!root || I18N.lang === 'en' && !I18N.was) return;
      const walk = (n) => {
        if (n.nodeType === 3) {
          if (n.__en === undefined) n.__en = n.nodeValue;
          const v = I18N.lang === 'en' ? n.__en : I18N.t(n.__en);
          if (n.nodeValue !== v) n.nodeValue = v;
          return;
        }
        if (n.nodeType !== 1 || I18N.skip(n)) return;
        for (const a of ATTRS) {
          if (!n.hasAttribute(a)) continue;
          const key = '__en_' + a;
          if (n[key] === undefined) n[key] = n.getAttribute(a);
          const v = I18N.lang === 'en' ? n[key] : I18N.t(n[key]);
          if (n.getAttribute(a) !== v) n.setAttribute(a, v);
        }
        for (const c of n.childNodes) walk(c);
      };
      walk(root);
    },
    // `code` from config.ini ('' or missing: Windows' language through the browser's).
    use(code) {
      const pick = code || (navigator.language || 'en').slice(0, 2).toLowerCase();
      const lang = T[pick] ? pick : 'en';
      if (lang === I18N.lang && I18N.started) return;
      I18N.was = I18N.was || lang !== 'en';
      I18N.lang = lang;
      I18N.started = true;
      document.documentElement.lang = lang;
      I18N.apply(document.body);
    },
  };
  window.I18N = I18N;
  // What app.js draws later: translated as it comes in.
  const watch = () => {
    new MutationObserver((list) => {
      if (I18N.lang === 'en' && !I18N.was) return;
      for (const m of list) {
        if (m.type === 'characterData') {
          const n = m.target;
          if (n.__busy) continue;
          n.__en = n.nodeValue;  // app.js wrote new English
          n.__busy = true;
          I18N.apply(n.parentNode);
          n.__busy = false;
        } else for (const n of m.addedNodes) if (!I18N.skip(n.parentNode || n)) I18N.apply(n);
      }
    }).observe(document.body, { childList: true, subtree: true });
    I18N.use('');
  };
  if (document.body) watch();
  else document.addEventListener('DOMContentLoaded', watch);
})();
