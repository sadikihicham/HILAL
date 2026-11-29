// Liste des processus et arrêt.
//
// ⚠️ C'est ici que HILAL cesse d'être en lecture seule. Tout le reste de l'app ne
// fait que LIRE des compteurs ; `kill_process` MUTE le système et peut détruire du
// travail non enregistré. Arbitrage de Hicham du 2026-09-03 : on autorise tout ce que
// le système d'exploitation autorise, la confirmation étant portée par l'interface.
// Il n'y a donc PAS de liste noire ici — mais le champ `mine` permet à l'interface de
// signaler ce qui sort du périmètre de l'utilisateur, et `is_self` d'éviter le
// suicide silencieux de l'application.
//
// L'énumération des processus est la lecture la plus coûteuse de tout le backend.
// Elle n'a donc PAS sa place dans `get_metrics` (appelé à 1 Hz en permanence) :
// `list_processes` est une commande à part, appelée seulement quand la vue Processus
// est ouverte. Fermer la vue supprime intégralement ce coût.

use serde::Serialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, UpdateKind, Users};

use crate::energy::EnergyMeter;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    /// Pourcentage d'UN cœur : 400 % = quatre cœurs saturés. Volontairement non
    /// normalisé, comme le Moniteur d'activité et `top`.
    pub cpu: f32,
    pub mem: u64,
    pub disk_read: u64,
    pub disk_write: u64,
    /// Watts réellement mesurés (macOS). `None` = pas de mesure disponible pour cette
    /// ligne ; l'interface bascule alors sur une estimation étiquetée comme telle.
    pub watts: Option<f64>,
    pub user: Option<String>,
    /// Appartient à l'utilisateur courant.
    pub mine: bool,
    /// C'est HILAL lui-même.
    pub is_self: bool,
    pub run_time: u64,
    pub status: String,
    /// Date de démarrage en secondes (métadonnée), puis identité native d’arrêt.
    pub start_time: u64,
    pub process_identity: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProcList {
    /// Nombre total de processus vus, avant filtre et avant troncature.
    pub total: usize,
    /// Nombre correspondant au filtre, avant troncature — pour dire « 12 sur 431 ».
    pub matched: usize,
    pub items: Vec<ProcInfo>,
    /// La plateforme fournit-elle une mesure d'énergie réelle (vs estimation) ?
    pub energy_measured: bool,
}

/// Ce que `refresh_processes` doit réellement collecter. On exclut délibérément
/// `with_tasks()` (les threads) : ils gonflent l'énumération sans rien apporter à un
/// tableau par processus.
fn refresh_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
        .with_cpu()
        .with_memory()
        .with_disk_usage()
        .with_user(UpdateKind::OnlyIfNotSet)
}

pub struct ProcSampler {
    users: Users,
    meter: EnergyMeter,
    last: Option<std::time::Instant>,
}

impl ProcSampler {
    pub fn new() -> Self {
        Self {
            users: Users::new_with_refreshed_list(),
            meter: EnergyMeter::default(),
            last: None,
        }
    }

    pub fn collect(
        &mut self,
        system: &mut sysinfo::System,
        sort: &str,
        filter: &str,
        limit: usize,
    ) -> ProcList {
        let now = std::time::Instant::now();
        // Fenêtre réelle entre deux appels : c'est elle qui convertit les compteurs
        // cumulés (énergie, octets disque) en débits. Le premier appel n'a pas de
        // fenêtre, on l'ignore plutôt que d'inventer une durée.
        let elapsed = self.last.map(|t| (now - t).as_secs_f64()).unwrap_or(0.0);
        self.last = Some(now);

        // Guard the actual rolling sample, not just the later display snapshot.
        // A PID discovered during this refresh becomes actionable on the next poll.
        let mut identities: std::collections::HashMap<_, _> = system.processes().keys()
            .filter_map(|pid| crate::process_identity::read(pid.as_u32()).map(|identity| (*pid, identity)))
            .collect();
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind());

        let self_pid = sysinfo::get_current_pid().ok();
        let my_uid = self_pid
            .and_then(|p| system.process(p))
            .and_then(|p| p.user_id())
            .cloned();

        let pids: Vec<u32> = system.processes().keys().map(|p| p.as_u32()).collect();
        let watts = self.meter.sample(&pids, elapsed);

        let total = pids.len();
        let needle = filter.trim().to_lowercase();

        let mut items: Vec<ProcInfo> = system
            .processes()
            .iter()
            .filter_map(|(pid, proc)| {
                let name = proc.name().to_string_lossy().to_string();
                if !needle.is_empty()
                    && !name.to_lowercase().contains(&needle)
                    && !pid.as_u32().to_string().contains(&needle)
                {
                    return None;
                }
                let io = proc.disk_usage();
                let rate = |bytes: u64| {
                    if elapsed > 0.0 { (bytes as f64 / elapsed).round() as u64 } else { 0 }
                };
                let uid = proc.user_id();
                Some(ProcInfo {
                    pid: pid.as_u32(),
                    name,
                    cpu: proc.cpu_usage(),
                    mem: proc.memory(),
                    disk_read: rate(io.read_bytes),
                    disk_write: rate(io.written_bytes),
                    watts: watts.get(&pid.as_u32()).copied(),
                    user: uid
                        .and_then(|u| self.users.get_user_by_id(u))
                        .map(|u| u.name().to_string()),
                    mine: match (&my_uid, uid) {
                        (Some(mine), Some(theirs)) => mine == theirs,
                        // Sans identité lisible des deux côtés, on n'affirme rien :
                        // l'interface préfère un avertissement à une fausse assurance.
                        _ => false,
                    },
                    is_self: Some(*pid) == self_pid,
                    run_time: proc.run_time(),
                    status: proc.status().to_string(),
                    start_time: proc.start_time(),
                    process_identity: None,
                })
            })
            .collect();

        let matched = items.len();
        sort_items(&mut items, sort);
        items.truncate(limit.clamp(1, 500));
        // Bracket a fresh snapshot of the visible rows. The rolling sampler can
        // still describe the previous owner of a PID when the token is read.
        let mut visible = sysinfo::System::new();
        let pids: Vec<_> = items.iter().map(|item| Pid::from_u32(item.pid)).collect();
        visible.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing().with_user(UpdateKind::Always),
        );

        for item in &mut items {
            let pid = Pid::from_u32(item.pid);
            let Some(proc) = visible.process(pid) else { continue };
            let Some(identity) = stable_identity(identities.remove(&pid), crate::process_identity::read(item.pid))
            else {
                continue;
            };
            // The actionable identity and its display fields come from the same
            // verified snapshot. Keep the rolling sampler for performance counters.
            item.name = proc.name().to_string_lossy().into_owned();
            item.start_time = proc.start_time();
            item.user = proc.user_id()
                .and_then(|uid| self.users.get_user_by_id(uid))
                .map(|user| user.name().to_owned());
            item.mine = my_uid.as_ref().zip(proc.user_id()).is_some_and(|(a, b)| a == b);
            item.run_time = proc.run_time();
            item.status = proc.status().to_string();
            item.process_identity = Some(identity);
        }

        ProcList {
            total,
            matched,
            items,
            energy_measured: crate::energy::MEASURED,
        }
    }
}

fn stable_identity(before: Option<String>, after: Option<String>) -> Option<String> {
    before.filter(|identity| after.as_ref() == Some(identity))
}

fn sort_items(items: &mut [ProcInfo], sort: &str) {
    // `total_cmp` plutôt que `partial_cmp().unwrap()` : un NaN venant d'un capteur ne
    // doit pas faire paniquer le backend au milieu d'un tri.
    match sort {
        "mem" => items.sort_by(|a, b| b.mem.cmp(&a.mem)),
        "energy" => items.sort_by(|a, b| {
            b.watts.unwrap_or(-1.0).total_cmp(&a.watts.unwrap_or(-1.0))
        }),
        "disk" => items.sort_by(|a, b| {
            (b.disk_read + b.disk_write).cmp(&(a.disk_read + a.disk_write))
        }),
        "name" => items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        "pid" => items.sort_by(|a, b| a.pid.cmp(&b.pid)),
        // "cpu" et tout tri inconnu : la colonne par défaut.
        _ => items.sort_by(|a, b| b.cpu.total_cmp(&a.cpu)),
    }
}

/// Issue d'une demande d'arrêt. Volontairement explicite : l'interface doit pouvoir
/// dire POURQUOI un arrêt a échoué plutôt que d'afficher un échec muet.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KillOutcome {
    pub ok: bool,
    /// Clé i18n, pas une phrase — les 3 langues restent maintenues côté frontend.
    pub reason: String,
}

/// Vérifie l’identité de l’instance confirmée avant de demander son arrêt.
pub fn kill(system: &sysinfo::System, pid: u32, force: bool, expected_identity: &str) -> KillOutcome {
    let key = Pid::from_u32(pid);
    if sysinfo::get_current_pid().ok() == Some(key) {
        // Se tuer soi-même ferait disparaître la fenêtre sans un mot. Ce n'est pas une
        // protection système, c'est de la cohérence d'interface : il y a « Quitter »
        // dans le menu de la barre d'état pour ça.
        return KillOutcome { ok: false, reason: "killSelf".into() };
    }
    if system.process(key).is_none() {
        return KillOutcome { ok: false, reason: "killGone".into() };
    }
    if expected_identity.is_empty() {
        return KillOutcome { ok: false, reason: "killNoIdentity".into() };
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use crate::process_identity::Target;
        let result = (|| {
            let target = Target::open(pid).map_err(bound_signal_error)?;
            if target.identity().map_err(bound_signal_error)? != expected_identity {
                return Err("killChanged");
            }
            target.signal(force).map_err(bound_signal_error)
        })();
        let (ok, reason) = match result {
            Ok(()) => (true, if force { "killForced" } else { "killSent" }),
            Err(reason) => (false, reason),
        };
        KillOutcome { ok, reason: reason.into() }
    }

    #[cfg(target_os = "windows")]
    {
        let result = (|| {
            let target = crate::process_identity::Target::open(pid, force)
                .map_err(windows_stop_error)?;
            if target.identity().map_err(windows_stop_error)? != expected_identity {
                return Err("killChanged");
            }
            if !force {
                return Err("killNoSignal");
            }
            target.terminate().map_err(windows_stop_error)
        })();
        let (ok, reason) = match result {
            Ok(()) => (true, "killForced"),
            Err(reason) => (false, reason),
        };
        KillOutcome { ok, reason: reason.into() }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = force;
        KillOutcome { ok: false, reason: "killNoIdentity".into() }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn bound_signal_error(error: std::io::Error) -> &'static str {
    use std::io::ErrorKind;
    match error.raw_os_error() {
        Some(libc::ESRCH | libc::ENOENT) => "killGone",
        Some(libc::ENOSYS | libc::ENOTSUP) => "killSafeUnavailable",
        _ if error.kind() == ErrorKind::Unsupported => "killSafeUnavailable",
        _ if error.kind() == ErrorKind::InvalidData => "killNoIdentity",
        _ => "killDenied",
    }
}

#[cfg(target_os = "windows")]
fn windows_stop_error(error: std::io::Error) -> &'static str {
    const ERROR_INVALID_PARAMETER: i32 = 87;
    match error.raw_os_error() {
        Some(ERROR_INVALID_PARAMETER) => "killGone",
        _ if error.kind() == std::io::ErrorKind::InvalidData => "killNoIdentity",
        _ => "killDenied",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, name: &str, cpu: f32, mem: u64, watts: Option<f64>) -> ProcInfo {
        ProcInfo {
            pid, name: name.into(), cpu, mem,
            disk_read: 0, disk_write: 0, watts,
            user: None, mine: true, is_self: false, run_time: 0, status: "Run".into(),
            start_time: 0, process_identity: None,
        }
    }

    #[test]
    fn identity_must_survive_the_snapshot() {
        let original = || Some("original".to_owned());
        assert_eq!(stable_identity(original(), original()), original());
        assert_eq!(stable_identity(original(), Some("replacement".into())), None);
        assert_eq!(stable_identity(original(), None), None);
        assert_eq!(stable_identity(None, original()), None);
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn un_pid_reattribue_n_est_pas_tue() {
        // Il faut un processus RÉEL qui ne soit pas nous-mêmes : la garde anti-suicide
        // s'exécute avant celle-ci et masquerait le résultat. On engendre donc un enfant,
        // et on l'arrête proprement à la fin quoi qu'il arrive.
        #[cfg(target_os = "windows")]
        let mut program = {
            let mut command = std::process::Command::new("powershell.exe");
            command.args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 30"]);
            command
        };
        #[cfg(not(target_os = "windows"))]
        let mut program = {
            let mut command = std::process::Command::new("sleep");
            command.arg("30");
            command
        };
        let mut enfant = program.spawn().expect("impossible de lancer le processus témoin");
        let pid = enfant.id();

        let mut system = sysinfo::System::new();
        system.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);
        // Le PID et la seconde de démarrage visibles restent identiques. Seule
        // l’identité native présentée à la commande correspond à une autre instance.
        let identity = crate::process_identity::read(pid).expect("identité du témoin");
        let wrong_identity = format!("{identity}:previous");
        for force in [false, true] {
            for (token, reason) in [(wrong_identity.as_str(), "killChanged"), ("", "killNoIdentity")] {
                let refusal = kill(&system, pid, force, token);
                assert!(!refusal.ok);
                assert_eq!(refusal.reason, reason);
                assert!(enfant.try_wait().unwrap().is_none(), "le témoin doit rester vivant");
            }
        }

        #[cfg(target_os = "windows")]
        {
            let graceful = kill(&system, pid, false, &identity);
            assert!(!graceful.ok);
            assert_eq!(graceful.reason, "killNoSignal");
            assert!(enfant.try_wait().unwrap().is_none());
        }

        let ok = kill(&system, pid, true, &identity);
        assert!(ok.ok, "l’identité correcte doit autoriser l’arrêt : {}", ok.reason);
        let _ = enfant.wait();
    }

    #[test]
    fn tri_par_defaut_sur_le_cpu_decroissant() {
        let mut v = vec![p(1, "a", 3.0, 10, None), p(2, "b", 90.0, 5, None)];
        sort_items(&mut v, "inconnu");
        assert_eq!(v[0].pid, 2);
    }

    #[test]
    fn tri_energie_relegue_les_lignes_sans_mesure() {
        let mut v = vec![
            p(1, "sans", 0.0, 0, None),
            p(2, "faible", 0.0, 0, Some(0.1)),
            p(3, "fort", 0.0, 0, Some(9.0)),
        ];
        sort_items(&mut v, "energy");
        assert_eq!(v.iter().map(|x| x.pid).collect::<Vec<_>>(), vec![3, 2, 1]);
    }

    #[test]
    fn un_nan_de_capteur_ne_fait_pas_paniquer_le_tri() {
        let mut v = vec![p(1, "a", f32::NAN, 0, None), p(2, "b", 5.0, 0, None)];
        sort_items(&mut v, "cpu");
        assert_eq!(v.len(), 2);
    }

    /// Test d'INTÉGRATION : parle au vrai système. Il couvre ce qu'aucun test de tri
    /// ne peut voir — que l'énumération renvoie des valeurs exploitables et que le
    /// FFI d'énergie lit réellement `ri_energy_nj` (une disposition mémoire fausse
    /// donnerait des watts absurdes, pas une erreur).
    #[test]
    fn enumere_le_vrai_systeme_et_mesure_l_energie() {
        let mut system = sysinfo::System::new();
        let mut sampler = ProcSampler::new();

        // Premier passage : amorce les compteurs cumulés (aucune fenêtre de mesure).
        sampler.collect(&mut system, "cpu", "", 500);
        std::thread::sleep(std::time::Duration::from_millis(400));
        let list = sampler.collect(&mut system, "cpu", "", 500);

        assert!(list.total > 5, "un système vivant a plus de 5 processus");
        assert_eq!(list.matched, list.total, "sans filtre, tout correspond");
        let moi = std::process::id();
        assert!(
            list.items.iter().any(|p| p.pid == moi && p.is_self),
            "le processus de test doit se reconnaître lui-même"
        );

        for p in &list.items {
            assert!(p.cpu.is_finite() && p.cpu >= 0.0, "CPU aberrant sur {}", p.name);
            if let Some(w) = p.watts {
                // Une disposition `rusage_info_v6` décalée lirait un autre champ et
                // produirait des ordres de grandeur délirants. 1 kW par processus est
                // une borne large mais suffisante pour attraper ça.
                assert!(w.is_finite() && (0.0..1000.0).contains(&w), "{} : {w} W", p.name);
            }
        }

        #[cfg(target_os = "macos")]
        assert!(
            list.items.iter().any(|p| p.watts.is_some()),
            "macOS doit fournir au moins une mesure d'énergie réelle"
        );

        for p in list.items.iter().take(8) {
            eprintln!(
                "  {:>6}  {:<28} {:>6.1}%  {:>9}  {}",
                p.pid,
                p.name.chars().take(28).collect::<String>(),
                p.cpu,
                format!("{:.1} Mo", p.mem as f64 / 1e6),
                p.watts.map_or("—".into(), |w| format!("{w:.3} W")),
            );
        }
    }

    /// Reproduit la CADENCE RÉELLE de l'application (2 s), pas les 400 ms du test
    /// d'intégration : c'est à cette cadence que l'interface affiche « estimation »
    /// partout, symptôme d'une mesure d'énergie qui ne remonte pas.
    #[test]
    fn la_mesure_d_energie_tient_a_la_cadence_de_l_application() {
        let mut system = sysinfo::System::new();
        let mut sampler = ProcSampler::new();
        let a = sampler.collect(&mut system, "cpu", "", 500);
        std::thread::sleep(std::time::Duration::from_millis(2000));
        let b = sampler.collect(&mut system, "cpu", "", 500);
        let mesures = b.items.iter().filter(|p| p.watts.is_some()).count();
        eprintln!(
            "  1er tick : {}/{} mesurés · 2e tick : {}/{} mesurés",
            a.items.iter().filter(|p| p.watts.is_some()).count(), a.items.len(),
            mesures, b.items.len(),
        );
        // Le premier tick n'a jamais de mesure : il n'existe pas encore de point de
        // comparaison. Vrai sur toutes les plateformes.
        assert_eq!(
            a.items.iter().filter(|p| p.watts.is_some()).count(),
            0,
            "le premier relevé ne peut rien mesurer"
        );

        // 🪤 Le contrat DÉPEND de la plateforme, et l'oublier a fait échouer la CI Linux
        // (3e fois de la session que la plateforme absente trouve le défaut). On l'assert
        // dans les DEUX sens plutôt que de désactiver le test hors macOS : ailleurs,
        // l'absence de mesure est le comportement ATTENDU, pas une lacune du test.
        if crate::energy::MEASURED {
            assert!(mesures > 0, "macOS doit mesurer à 2 s d'intervalle");
        } else {
            assert_eq!(mesures, 0, "hors macOS, aucune mesure ne doit être inventée");
        }
    }

    #[test]
    fn le_filtre_reduit_bien_la_liste() {
        let mut system = sysinfo::System::new();
        let mut sampler = ProcSampler::new();
        sampler.collect(&mut system, "cpu", "", 500);

        // 🪤 Tout se vérifie DANS UN SEUL appel. Une version antérieure comparait
        // `total` entre deux `collect` successifs : le système en gagne ou en perd
        // entre-temps (échec observé à 1030 vs 1032) — un test bancal qui passait
        // par chance, CI comprise. On ne compare jamais deux échantillons vivants.
        let filtre = sampler.collect(&mut system, "cpu", "zzz-inexistant-zzz", 500);
        assert!(filtre.total > 5, "`total` compte TOUS les processus, filtre ignoré");
        assert_eq!(filtre.matched, 0, "aucun processus ne porte ce nom");
        assert!(filtre.items.is_empty());

        // Un filtre qui correspond forcément : le nom du binaire de test lui-même.
        let moi = std::process::id();
        let cible = sampler
            .collect(&mut system, "cpu", "", 500)
            .items
            .iter()
            .find(|p| p.pid == moi)
            .map(|p| p.name.clone());
        if let Some(nom) = cible {
            let vu = sampler.collect(&mut system, "cpu", &nom, 500);
            assert!(vu.matched >= 1, "le filtre « {nom} » doit trouver au moins ce test");
            assert!(vu.matched <= vu.total, "les correspondances sont un sous-ensemble");
            assert!(vu.items.iter().all(|p| p.name.to_lowercase().contains(&nom.to_lowercase())));
        }
    }

    #[test]
    fn tri_par_nom_insensible_a_la_casse() {
        let mut v = vec![p(1, "Zsh", 0.0, 0, None), p(2, "aria", 0.0, 0, None)];
        sort_items(&mut v, "name");
        assert_eq!(v[0].pid, 2);
    }
}
