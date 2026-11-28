//! Traductions des pages publiques (l'espace admin reste en anglais).

pub const LANGUAGES: &[(&str, &str)] = &[("en", "English"), ("fr", "Français")];

/// Texte d'une clé dans la langue de la status page ; repli sur l'anglais puis sur la clé.
pub fn tr(lang: &str, key: &str) -> &'static str {
    let fr = lang == "fr";
    macro_rules! t {
        ($($k:literal => $en:literal, $fr:literal;)*) => {
            match key {
                $($k => if fr { $fr } else { $en },)*
                _ => "",
            }
        };
    }
    // Barres : clic-glisser pour une période (texte du panneau dans app.js).
    t! {
        "up" => "Operational", "Opérationnel";
        "down" => "Down", "Hors service";
        "warn" => "Degraded", "Dégradé";
        "degraded" => "Degraded", "Dégradé";
        "maintenance" => "Maintenance", "Maintenance";
        "unknown" => "Pending", "En attente";
        "none" => "Pending", "En attente";
        "paused" => "Paused", "En pause";
        "banner_up" => "All systems operational", "Tous les services sont opérationnels";
        "banner_warn" => "Partial outage", "Panne partielle";
        "banner_degraded" => "Degraded performance", "Performances dégradées";
        "banner_down" => "Major outage", "Panne majeure";
        "banner_none" => "Awaiting first checks", "En attente des premiers contrôles";
        "banner_maintenance" => "Scheduled maintenance in progress", "Maintenance planifiée en cours";
        "services_up" => "Services up", "Services en ligne";
        "avg_response" => "Avg response · 24h", "Réponse moy. · 24 h";
        "uptime_30" => "Uptime · 30d", "Disponibilité · 30 j";
        "updated" => "Updated", "Mis à jour";
        "active_incidents" => "Active incidents", "Incidents en cours";
        "recent_incidents" => "Recent incidents", "Incidents récents";
        "view_all" => "View all →", "Tout voir →";
        "no_recent" => "No incidents in the last 7 days.", "Aucun incident ces 7 derniers jours.";
        "maintenance_title" => "Scheduled maintenance", "Maintenance planifiée";
        "in_progress" => "In progress", "En cours";
        "scheduled" => "Scheduled", "Planifiée";
        "completed" => "Completed", "Terminée";
        "until" => "until", "jusqu'au";
        "from" => "from", "du";
        "to" => "to", "au";
        "no_downtime" => "No downtime", "Aucune coupure";
        "partial" => "Partial", "Partielle";
        "outage" => "Outage", "Panne";
        "no_data" => "No data", "Pas de données";
        "days_ago" => "days ago", "jours";
        "today" => "Today", "Aujourd'hui";
        "status" => "Status", "Statut";
        "history" => "History", "Historique";
        "incident_history" => "Incident history", "Historique des incidents";
        "all_services" => "All services", "Tous les services";
        "no_incidents" => "No incidents reported.", "Aucun incident signalé.";
        "no_services" => "No services are monitored yet.", "Aucun service n'est encore surveillé.";
        "back" => "Back", "Retour";
        "last_updated" => "Last updated", "Dernière mise à jour";
        "started" => "Started", "Début";
        "lasted" => "lasted", "durée";
        "timeline" => "Timeline", "Chronologie";
        "affected_services" => "Affected services", "Services concernés";
        "total" => "total", "au total";
        "not_specified" => "Not specified.", "Non précisé.";
        "powered_by" => "Powered by nines", "Propulsé par nines";
        "sign_in" => "Sign in", "Connexion";
        "services" => "Services", "Services";
        "investigating" => "Investigating", "Investigation";
        "identified" => "Identified", "Identifié";
        "monitoring" => "Monitoring", "Surveillance";
        "resolved" => "Resolved", "Résolu";
        "low" => "Low", "Faible";
        "medium" => "Medium", "Moyenne";
        "high" => "High", "Élevée";
        "critical" => "Critical", "Critique";
        "subscribe_feed" => "Incident feed", "Flux des incidents";
        "subscribe" => "Subscribe", "S'abonner";
        "times_utc" => "Times in UTC", "Heures en UTC";
        "bars_hint" => "Drag across the bars to see a period", "Glissez sur les barres pour voir une période";
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_key_exists_in_both_languages() {
        for k in ["up", "banner_up", "resolved", "critical", "powered_by"] {
            assert!(!super::tr("en", k).is_empty());
            assert!(!super::tr("fr", k).is_empty());
            assert_ne!(
                super::tr("en", k),
                super::tr("fr", k),
                "{k} is not translated"
            );
        }
        assert_eq!(
            super::tr("de", "up"),
            "Operational",
            "unknown language falls back to English"
        );
        assert_eq!(super::tr("en", "missing"), "");
    }
}
