// @vitest-environment jsdom
//
// Tests de RENDU de l'écran HUD. Complètent `compute.test.ts` (arithmétique pure)
// en couvrant ce que celui-ci ne peut pas voir : une vue qui ne s'affiche plus, un
// libellé non traduit, le RTL qui ne s'applique pas, un réglage qui ne persiste
// pas. `App.tsx` fait ~980 lignes et n'avait aucune couverture.
//
// Le pont Tauri est mocké : on force `inTauri()` à true et on injecte des métriques
// FIXES. Sans ça l'app retomberait sur son jeu de démonstration, qui dérive
// aléatoirement à chaque tick — des assertions sur des chiffres seraient instables.
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { Metrics, Proc, ProcList } from '../src/lib/metrics';
import pkg from '../package.json';

const box = vi.hoisted(() => ({
  metrics: null as unknown as Metrics,
  procs: null as unknown as ProcList,
  kills: [] as { pid: number; force: boolean; processIdentity: string }[],
  procCalls: [] as { sort: string; filter: string }[],
  tray: [] as { title: string | null; tooltip: string }[],
  trayVisible: true,
}));

vi.mock('../src/lib/metrics', () => ({
  inTauri: () => true,
  fetchMetrics: async () => box.metrics,
  fetchProcesses: async (sort: string, filter: string) => {
    box.procCalls.push({ sort, filter });
    return box.procs;
  },
  killProcess: async (pid: number, force: boolean, processIdentity: string) => {
    box.kills.push({ pid, force, processIdentity });
    return { ok: true, reason: force ? 'killForced' : 'killSent' };
  },
  setTrayLabel: async (title: string | null, tooltip: string) => { box.tray.push({ title, tooltip }); },
  setTrayMenuLabels: async () => {},
  setTrayVisible: async (v: boolean) => { box.trayVisible = v; },
}));

import App from '../src/App';

/** Machine saine par défaut ; chaque test surcharge ce qui l'intéresse. */
const makeMetrics = (over: Partial<Metrics> = {}): Metrics => ({
  cpu: { usage: 25, cores: 8, brand: 'Puce de test', perCore: [10, 20, 30, 40, 15, 25, 35, 45] },
  mem: { total: 16 * 2 ** 30, used: 4 * 2 ** 30, available: 12 * 2 ** 30 },
  swap: { total: 4 * 2 ** 30, used: 0 },
  disks: [{ name: 'Volume test', mount: '/', total: 1000 * 2 ** 30, available: 600 * 2 ** 30 }],
  net: { rxRate: 1024, txRate: 512, rxTotal: 0, txTotal: 0 },
  battery: { level: 0.9, state: 'discharging' },
  system: { name: 'macOS', osVersion: '26.1', kernel: '26.1.0', host: 'MACHINE-TEST', arch: 'aarch64', uptime: 3600 },
  ip: '10.0.0.1',
  // Reproduit la forme RÉELLE d'Apple Silicon : des capteurs valides ET des slots
  // vides à -9201 °C, pour que le filtrage soit réellement exercé par les tests.
  thermal: {
    components: [
      { label: 'PMU tdie1', temp: 41 },
      { label: 'PMU tdie1', temp: 44 },
      { label: 'PMU tdev1', temp: -9201.14 },
      { label: 'PMU tdev3', temp: -9199.43 },
      { label: 'gas gauge battery', temp: 32 },
      { label: 'NAND CH0 temp', temp: 35 },
    ],
    fans: [{ label: '1', rpm: 0, min: 1350, max: 5349 }, { label: '2', rpm: 2400, min: 1350, max: 5349 }],
    fansSupported: true,
    tempsSupported: true,
  },
  ...over,
});

const proc = (over: Partial<Proc> = {}): Proc => ({
  pid: 412, name: 'firefox', cpu: 62.4, mem: 1.8 * 2 ** 30, diskRead: 120e3, diskWrite: 40e3,
  watts: 3.2, user: 'sadiki', mine: true, isSelf: false, runTime: 7200,
  status: 'Run', startTime: 1_700_000_000, processIdentity: '9007199254740993', ...over,
});

const makeProcs = (items: Proc[] = [proc()]): ProcList =>
  ({ total: items.length, matched: items.length, items, energyMeasured: true });

const root = () => document.querySelector('#root > div, body > div > div') as HTMLElement;

/** Attend le premier tick de sondage. Ancre sur la charge CPU du bloc principal :
 *  unique à l'écran, contrairement au nom de volume qui apparaît deux fois
 *  (tuile « disque » ET ligne de la liste des volumes). */
const charge = () => screen.findByText('25.0');

beforeEach(() => {
  localStorage.clear();
  box.metrics = makeMetrics();
  box.procs = makeProcs();
  box.kills = [];
  box.procCalls = [];
  box.tray = [];
  box.trayVisible = true;
});
afterEach(cleanup);

describe('rendu initial', () => {
  it('affiche la marque, la version et le témoin « Direct »', async () => {
    render(<App />);
    expect(await screen.findByText(/HILAL/)).toBeTruthy();
    expect(screen.getByText(`v${pkg.version}`)).toBeTruthy();
    expect(screen.getByText('Direct')).toBeTruthy();
  });

  it('affiche les métriques réellement reçues, pas le jeu de démonstration', async () => {
    render(<App />);
    // 25 % de charge -> le grand chiffre du bloc CPU.
    expect(await screen.findByText('25.0')).toBeTruthy();
    expect(screen.getByText(/Puce de test/)).toBeTruthy();
    // Repos = 100 - 25.
    expect(screen.getByText('75%')).toBeTruthy();
  });

  it('rend les quatre tuiles de métriques et la liste des volumes', async () => {
    render(<App />);
    await charge();
    // Le nom du volume principal est affiché DEUX fois : en titre de la tuile
    // « disque » et dans la liste des volumes. C'est voulu, on le fige ici.
    expect(screen.getAllByText('Volume test')).toHaveLength(2);
    expect(screen.getByText('Mémoire')).toBeTruthy();
    // « Batterie » apparaît DEUX fois depuis l'ajout de la carte thermique : la tuile
    // de métrique et la tuile de température. Comme pour « Volume test », on fige les
    // deux plutôt que d'affaiblir l'assertion.
    expect(screen.getAllByText('Batterie')).toHaveLength(2);
    expect(screen.getByText('Réseau')).toBeTruthy();
    expect(screen.getByText(/volumes détectés/)).toBeTruthy();
  });
});

describe('score de santé', () => {
  it('machine saine : « Bon » et aucune alerte', async () => {
    render(<App />);
    expect(await screen.findByText('100')).toBeTruthy();
    expect(screen.getByText(/Bon/)).toBeTruthy();
    expect(screen.getByText(/aucune alerte/)).toBeTruthy();
  });

  it('machine saturée : bascule en « Dégradé » et compte les alertes', async () => {
    box.metrics = makeMetrics({
      cpu: { usage: 97, cores: 8, brand: 'Puce de test', perCore: [97] },
      mem: { total: 16 * 2 ** 30, used: 15.5 * 2 ** 30, available: 0.5 * 2 ** 30 },
      disks: [{ name: 'Volume test', mount: '/', total: 1000 * 2 ** 30, available: 10 * 2 ** 30 }],
    });
    render(<App />);
    expect(await screen.findByText(/Dégradé/)).toBeTruthy();
    expect(screen.getByText(/3 alertes/)).toBeTruthy();
  });
});

describe('navigation du rail', () => {
  const go = (titre: string) => fireEvent.click(screen.getByTitle(titre));

  it('bascule vers Système, Cœurs puis Réglages', async () => {
    render(<App />);
    await charge();

    go('Système');
    expect(screen.getByText('MACHINE-TEST')).toBeTruthy();
    expect(screen.getByText('aarch64')).toBeTruthy();

    go('Cœurs');
    expect(screen.getByText('Charge par cœur')).toBeTruthy();
    expect(screen.getByText(/Cœur 00/)).toBeTruthy();

    go('Réglages');
    expect(screen.getByText('Langue')).toBeTruthy();
    expect(screen.getByText('Apparence')).toBeTruthy();

    go('Vue d’ensemble');
    expect(screen.getAllByText('Volume test').length).toBeGreaterThan(0);
  });

  it('mémorise la vue courante', async () => {
    render(<App />);
    await charge();
    fireEvent.click(screen.getByTitle('Cœurs'));
    expect(localStorage.getItem('nav.view')).toBe('cores');
  });
});

describe('internationalisation', () => {
  it('démarre en français', async () => {
    render(<App />);
    expect(await screen.findByText('Processeur · Puce de test')).toBeTruthy();
  });

  it('bascule en anglais et traduit l’interface', async () => {
    render(<App />);
    await charge();
    fireEvent.click(screen.getByText('EN'));
    expect(screen.getByText('Processor · Puce de test')).toBeTruthy();
    expect(screen.getByText('Live')).toBeTruthy();
    expect(localStorage.getItem('app.lang')).toBe('en');
  });

  it('l’arabe passe le document en RTL', async () => {
    render(<App />);
    await charge();
    expect(root().getAttribute('dir')).toBe('ltr');
    fireEvent.click(screen.getByText('ع'));
    expect(root().getAttribute('dir')).toBe('rtl');
    expect(screen.getByText('مباشر')).toBeTruthy();
  });
});

describe('apparence', () => {
  it('le bouton de thème bascule sombre <-> clair et persiste', async () => {
    render(<App />);
    await charge();
    fireEvent.click(screen.getByTitle('Passer en clair'));
    expect(localStorage.getItem('theme.mode')).toBe('light');
    fireEvent.click(screen.getByTitle('Passer en sombre'));
    expect(localStorage.getItem('theme.mode')).toBe('dark');
  });

  it('le sélecteur d’accent persiste le choix', async () => {
    render(<App />);
    await charge();
    const barre = screen.getByText('Thème').parentElement as HTMLElement;
    fireEvent.click(within(barre).getByText('Vert'));
    expect(localStorage.getItem('display.accent')).toBe('green');
  });

  it('restaure les réglages mémorisés au démarrage', async () => {
    localStorage.setItem('app.lang', 'en');
    localStorage.setItem('nav.view', 'settings');
    render(<App />);
    expect(await screen.findByText('Language')).toBeTruthy();
    expect(screen.getByText('Appearance')).toBeTruthy();
  });
});

describe('cas dégradés', () => {
  it('poste fixe sans batterie : affiche la mention au lieu d’un pourcentage', async () => {
    box.metrics = makeMetrics({ battery: null });
    render(<App />);
    expect(await screen.findByText(/Aucune batterie/)).toBeTruthy();
  });

  it('aucun volume monté : la liste est vide sans planter', async () => {
    box.metrics = makeMetrics({ disks: [] });
    render(<App />);
    // Le compteur et son libellé sont dans le même noeud : on matche l'ensemble.
    expect(await screen.findByText(/^00\s+volumes détectés$/)).toBeTruthy();
    // Sans volume, la tuile « disque » retombe sur son libellé générique.
    expect(screen.getByText('Disque')).toBeTruthy();
  });
});


describe('carte thermique', () => {
  it('retient la température des capteurs de die et écarte les valeurs aberrantes', async () => {
    render(<App />);
    await charge();
    // Max des `tdie` (41 et 44 sur le MÊME libellé -> dédoublonné au maximum) = 44.
    expect(screen.getByText('44°C')).toBeTruthy();
    expect(screen.getByText('32°C')).toBeTruthy();  // batterie
    expect(screen.getByText('35°C')).toBeTruthy();  // stockage (NAND)
    // Les -9201 °C ne doivent JAMAIS atteindre l'écran, ni comme point le plus chaud.
    expect(screen.queryByText(/-920/)).toBeNull();
    // Le libellé accompagne le chiffre : sans lui, « 44 °C » n'est pas auditable.
    expect(screen.getByText(/Point le plus chaud PMU tdie1 44°C/)).toBeTruthy();
  });

  it('le décompte affiché tombe juste : 3 affichés + 3 non retenus = 6 lus', async () => {
    render(<App />);
    await charge();
    // Fixture : 6 capteurs bruts = 2 aberrants + 1 doublon de libellé + 3 retenus.
    // L'ancien décompte n'annonçait que les 2 aberrants et perdait le doublon en route.
    expect(screen.getByText(/3 capteurs · 3 non retenus \(aberrants ou en double\)/)).toBeTruthy();
  });

  it('un ventilateur à 0 tr/min est « à l’arrêt », pas « indisponible »', async () => {
    render(<App />);
    await charge();
    expect(screen.getByText('à l’arrêt')).toBeTruthy();
    expect(screen.getByText('2400 tr/min')).toBeTruthy();
  });

  it('plateforme sans API de ventilateur : le dit au lieu d’afficher zéro', async () => {
    box.metrics = makeMetrics({
      thermal: { ...makeMetrics().thermal, fans: [], fansSupported: false },
    });
    render(<App />);
    await charge();
    expect(screen.getByText(/indisponible sous Windows/)).toBeTruthy();
  });

  it('aucun capteur thermique lisible : message explicite, pas de 0 °C', async () => {
    box.metrics = makeMetrics({
      thermal: { components: [], fans: [], fansSupported: true, tempsSupported: false },
    });
    render(<App />);
    await charge();
    expect(screen.getByText(/Aucun capteur thermique lisible/)).toBeTruthy();
  });
});

describe('vue Processus', () => {
  const ouvrir = async () => {
    render(<App />);
    await charge();
    fireEvent.click(screen.getByTitle('Processus'));
    return screen.findByText('firefox');
  };

  // La confirmation d'arrêt est protégée par un délai (cf. « la confirmation d'arrêt ne
  // doit pas pouvoir être contournée ») : sans horloge pilotée, deux `fireEvent.click`
  // consécutifs seraient pris pour un double-clic et bloqués.
  let horloge = 2_000_000;
  const attendreLecture = () => { horloge += 900; };
  beforeEach(() => { horloge = 2_000_000; vi.spyOn(Date, 'now').mockImplementation(() => horloge); });
  afterEach(() => { vi.restoreAllMocks(); });

  it('liste les processus avec leurs colonnes', async () => {
    await ouvrir();
    expect(screen.getByText('62.4%')).toBeTruthy();
    expect(screen.getByText('1.8 Go')).toBeTruthy();
    expect(screen.getByText('3.20 W')).toBeTruthy();
  });

  it('bascule le tri et le mémorise', async () => {
    await ouvrir();
    fireEvent.click(screen.getByText(/^Mémoire/));
    expect(localStorage.getItem('proc.sort')).toBe('mem');
    expect(box.procCalls.at(-1)?.sort).toBe('mem');
  });

  it('affiche une estimation étiquetée quand le noyau ne mesure pas', async () => {
    box.procs = makeProcs([proc({ watts: null, cpu: 10, diskRead: 1e6, diskWrite: 0 })]);
    await ouvrir();
    // 10 % de CPU + 1 Mo/s d'E/S x2 = 12.0, marqué « estimation ».
    expect(screen.getByText('12.0')).toBeTruthy();
    expect(screen.getAllByText('estimation').length).toBeGreaterThan(0);
  });

  it('avertit sur un processus système critique et sur celui d’un autre utilisateur', async () => {
    box.procs = makeProcs([proc({ pid: 143, name: 'WindowServer', mine: false, user: 'root' })]);
    await ouvrir().catch(() => null);
    await screen.findByText('WindowServer');
    expect(screen.getByText('Processus système critique')).toBeTruthy();
    expect(screen.getByText('Appartient à un autre utilisateur')).toBeTruthy();
  });

  it('l’arrêt demande confirmation AVANT d’agir', async () => {
    await ouvrir();
    fireEvent.click(screen.getByText('Quitter'));
    // Premier clic : rien n'est envoyé, la question est posée.
    expect(box.kills).toHaveLength(0);
    expect(screen.getByText(/Demander à ce processus de quitter/)).toBeTruthy();

    attendreLecture();
    fireEvent.click(screen.getByText(/Quitter ✓/));
    expect(box.kills).toEqual([{ pid: 412, force: false, processIdentity: '9007199254740993' }]);
  });

  it('l’arrêt forcé annonce la perte de travail et transmet force=true', async () => {
    await ouvrir();
    fireEvent.click(screen.getByText('Forcer'));
    expect(screen.getByText(/travail non enregistré sera perdu/)).toBeTruthy();
    attendreLecture();
    fireEvent.click(screen.getByText(/Forcer ✓/));
    expect(box.kills).toEqual([{ pid: 412, force: true, processIdentity: '9007199254740993' }]);
  });

  it.each([
    { action: 'Quitter', force: false },
    { action: 'Forcer', force: true },
  ])('« $action » exige une nouvelle confirmation si le PID est réattribué la même seconde', async ({ action, force }) => {
    await ouvrir();
    fireEvent.click(screen.getByText(action));

    const replacement = proc({ name: 'nouveau processus', processIdentity: '9007199254740994' });
    box.procs = makeProcs([replacement]);
    fireEvent.click(screen.getByText(/^Mémoire/));
    await screen.findByText(replacement.name);

    attendreLecture();
    expect(screen.queryByText(`${action} ✓`)).toBeNull();
    fireEvent.click(screen.getByText(action));
    expect(box.kills).toHaveLength(0);

    attendreLecture();
    fireEvent.click(screen.getByText(`${action} ✓`));
    expect(box.kills).toEqual([{ pid: replacement.pid, force, processIdentity: replacement.processIdentity }]);
  });

  it('désactive les deux actions si l’identité native est indisponible', async () => {
    box.procs = makeProcs([proc({ processIdentity: null })]);
    await ouvrir();
    for (const action of ['Quitter', 'Forcer']) {
      const button = screen.getByRole<HTMLButtonElement>('button', { name: action });
      expect(button.disabled).toBe(true);
      fireEvent.click(button);
    }
    expect(box.kills).toHaveLength(0);
  });

  it('annuler une confirmation n’envoie rien', async () => {
    await ouvrir();
    fireEvent.click(screen.getByText('Forcer'));
    fireEvent.click(screen.getByText('Annuler'));
    expect(box.kills).toHaveLength(0);
    expect(screen.queryByText(/travail non enregistré/)).toBeNull();
  });

  it('cliquer une ligne déplie son détail', async () => {
    await ouvrir();
    expect(screen.queryByText(/Utilisateur : sadiki/)).toBeNull();
    fireEvent.click(screen.getByText('firefox'));
    expect(screen.getByText(/Utilisateur : sadiki/)).toBeTruthy();
  });
});

describe('icône de barre d’état', () => {
  // 🪤 INSTABILITÉ CORRIGÉE le 2026-09-04 (~1 échec sur 4 en suite complète, toujours
  //    vert en isolation, donc invisible quand on relance le seul fichier fautif).
  //    `charge()` n'attend que l'apparition du texte « 25.0 » dans le DOM. La poussée
  //    vers la barre d'état est un effet SÉPARÉ, et `setTrayLabel` est asynchrone :
  //    rien ne garantit qu'il ait été vidé à cet instant. `box.tray` est alors encore
  //    vide, `at(-1)` vaut `undefined`, et l'assertion tombe sur un `undefined` qui ne
  //    dit rien de la cause. On attend donc explicitement l'effet.
  //    Depuis le 2026-09-04 cette porte est BLOQUANTE : une instabilité ici refuse des
  //    PR au hasard, ce qui apprend à relancer sans lire — exactement ce qu'une porte
  //    ne doit jamais enseigner.
  const dernierTray = () => box.tray.at(-1);

  it('pousse la charge CPU par défaut', async () => {
    render(<App />);
    await charge();
    await waitFor(() => expect(dernierTray()?.title).toBe('25%'));
    expect(dernierTray()?.tooltip).toContain('CPU 25%');
  });

  it('le choix « Température » affiche les degrés, et « Désactivée » masque l’icône', async () => {
    render(<App />);
    await charge();
    fireEvent.click(screen.getByTitle('Réglages'));

    const carte = screen.getByText('Icône de barre d’état').parentElement?.parentElement as HTMLElement;
    fireEvent.click(within(carte).getByText('Température'));
    // Même course : le clic met l'état à jour de façon synchrone, la poussée vers la
    // barre d'état non. Ce test n'avait pas encore échoué — il l'aurait fait un jour.
    await waitFor(() => expect(dernierTray()?.title).toBe('44°'));
    expect(localStorage.getItem('tray.metric')).toBe('temp');

    fireEvent.click(within(carte).getByText('Désactivée'));
    await waitFor(() => expect(box.trayVisible).toBe(false));
  });
});

describe('accent gris (remplace le rouge)', () => {
  it('le sélecteur propose Gris et le mémorise', async () => {
    render(<App />);
    await charge();
    const barre = screen.getByText('Thème').parentElement as HTMLElement;
    expect(within(barre).queryByText('Rouge')).toBeNull();
    fireEvent.click(within(barre).getByText('Gris'));
    expect(localStorage.getItem('display.accent')).toBe('gray');
  });

  it('un réglage « red » hérité bascule sur gris au lieu d’être ignoré', async () => {
    localStorage.setItem('display.accent', 'red');
    render(<App />);
    await charge();
    expect(localStorage.getItem('display.accent')).toBe('gray');
  });
});

describe('la confirmation d’arrêt ne doit pas pouvoir être contournée', () => {
  const ouvrir = async () => {
    render(<App />);
    await charge();
    fireEvent.click(screen.getByTitle('Processus'));
    return screen.findByText('firefox');
  };

  // Le temps est piloté : c'est le SEUL moyen de distinguer un double-clic (deux
  // événements en quelques dizaines de ms) d'une décision réelle (lire puis cliquer).
  let horloge = 1_000_000;
  const avancer = (ms: number) => { horloge += ms; };
  beforeEach(() => { horloge = 1_000_000; vi.spyOn(Date, 'now').mockImplementation(() => horloge); });
  afterEach(() => { vi.restoreAllMocks(); });

  it.each(['Quitter', 'Forcer'])('un double-clic sur « %s » laisse la confirmation ouverte', async (action) => {
    await ouvrir();
    const bouton = screen.getByRole('button', { name: action });
    const boutons = within(bouton.parentElement!);
    const emplacement = boutons.getAllByRole('button').indexOf(bouton);

    fireEvent.click(bouton);
    avancer(80);
    // Le premier clic remplace les nœuds. Le second touche le même emplacement,
    // qui doit rester celui de l’action choisie, jamais celui d’« Annuler ».
    fireEvent.click(boutons.getAllByRole('button')[emplacement]);

    expect(box.kills).toHaveLength(0);
    expect(boutons.getByRole('button', { name: `${action} ✓` })).toBeTruthy();
    expect(boutons.getByRole('button', { name: 'Annuler' })).toBeTruthy();
  });

  it('cliquer « ✓ » trop vite après l’armement est ignoré, même sur un autre nœud', async () => {
    await ouvrir();
    fireEvent.click(screen.getByText('Quitter'));
    avancer(120);
    fireEvent.click(screen.getByText(/Quitter ✓/));
    expect(box.kills).toHaveLength(0);
    // La question reste posée : rien n'a été fait dans le dos de l'utilisateur.
    expect(screen.getByText(/Demander à ce processus de quitter/)).toBeTruthy();
  });

  it('ignore un clic signalé comme second clic même après le délai minimal', async () => {
    await ouvrir();
    fireEvent.click(screen.getByText('Forcer'), { detail: 1 });
    avancer(450);
    fireEvent.click(screen.getByRole('button', { name: 'Forcer ✓' }), { detail: 2 });
    expect(box.kills).toHaveLength(0);
    expect(screen.getByRole('button', { name: 'Forcer ✓' })).toBeTruthy();
  });

  it('une confirmation DÉLIBÉRÉE (après lecture) passe normalement', async () => {
    await ouvrir();
    fireEvent.click(screen.getByText('Quitter'));
    avancer(900);
    fireEvent.click(screen.getByText(/Quitter ✓/));
    expect(box.kills).toEqual([{ pid: 412, force: false, processIdentity: '9007199254740993' }]);
  });

  // Sans cette transmission, le backend ne peut pas refuser un PID réattribué : toute la
  // garde TOCTOU serait rompue côté frontend, silencieusement.
  it('l’identité native affichée est transmise sans perte au backend', async () => {
    box.procs = makeProcs([proc({ pid: 4711, name: 'slack', processIdentity: '18446744073709551615' })]);
    render(<App />);
    await charge();
    fireEvent.click(screen.getByTitle('Processus'));
    await screen.findByText('slack');
    fireEvent.click(screen.getByText('Quitter'));
    avancer(900);
    fireEvent.click(screen.getByText(/Quitter ✓/));
    expect(box.kills).toEqual([{ pid: 4711, force: false, processIdentity: '18446744073709551615' }]);
  });

  it('« Annuler » reste immédiat : rien de destructif à protéger', async () => {
    await ouvrir();
    fireEvent.click(screen.getByText('Forcer'));
    fireEvent.click(screen.getByText('Annuler'));
    expect(box.kills).toHaveLength(0);
    expect(screen.queryByText(/travail non enregistré/)).toBeNull();
  });
});
