//! The job sites the worker searches and applies on in the signed-in browser, besides LinkedIn and
//! Kariyer.net (which have their own, older code paths): Indeed, the Turkish sites Yenibiriş,
//! SecretCV and Youthall, and XING, StepStone, Welcome to the Jungle and Wellfound.
//!
//! Every search on these sites costs a browser session, and each needs the user to sign in once in
//! the Login Browser. So all but Indeed are opt-in: they are searched only when the user ticks them
//! under the sources.

use giga_core::pyurl::{quote, quote_plus};
use giga_core::text::ascii_fold;

/// A job site used in the signed-in browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignInPortal {
    /// The portal name: `jobs.ats`, the source name and the playbook key.
    pub portal: &'static str,
    /// The name shown to the user.
    pub label: &'static str,
    /// Its own domain. A login wall or CAPTCHA on any other site (an employer's form it links to)
    /// says nothing about this one.
    pub home: &'static str,
    /// The page the Login Browser opens for it.
    pub login_url: &'static str,
    /// Searched only when the user ticked it under the sources.
    pub opt_in: bool,
    /// A Turkish site: its jobs are in Turkey.
    pub turkish: bool,
}

const fn portal(
    portal: &'static str,
    label: &'static str,
    home: &'static str,
    login_url: &'static str,
    opt_in: bool,
    turkish: bool,
) -> SignInPortal {
    SignInPortal { portal, label, home, login_url, opt_in, turkish }
}

/// The sites, in the order their searches run.
pub const SIGN_IN_PORTALS: [SignInPortal; 8] = [
    portal("indeed", "Indeed", "indeed.com", "https://secure.indeed.com/auth", false, false),
    portal("yenibiris", "Yenibiriş", "yenibiris.com", "https://www.yenibiris.com/uye-girisi", true, true),
    portal("secretcv", "SecretCV", "secretcv.com", "https://www.secretcv.com/giris-yap", true, true),
    portal("youthall", "Youthall", "youthall.com", "https://www.youthall.com/tr/login", true, true),
    portal("xing", "XING", "xing.com", "https://login.xing.com/", true, false),
    // StepStone refuses scripted requests, so its sign-in page could not be checked: the Login
    // Browser opens the home page and the user signs in from there.
    portal("stepstone", "StepStone", "stepstone.de", "https://www.stepstone.de/", true, false),
    portal(
        "wttj",
        "Welcome to the Jungle",
        "welcometothejungle.com",
        "https://www.welcometothejungle.com/en/authenticate/signin",
        true,
        false,
    ),
    portal("wellfound", "Wellfound", "wellfound.com", "https://wellfound.com/login", true, false),
];

/// The site called `portal`, if it is one of [`SIGN_IN_PORTALS`].
pub fn sign_in_portal(portal: &str) -> Option<&'static SignInPortal> {
    SIGN_IN_PORTALS.iter().find(|p| p.portal == portal)
}

/// True when `host` is `domain` or one of its subdomains (`tr.indeed.com` is on `indeed.com`).
pub fn on_domain(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'))
}

/// The site whose domain `host` is on.
pub fn portal_for_host(host: &str) -> Option<&'static SignInPortal> {
    SIGN_IN_PORTALS.iter().find(|p| on_domain(host, p.home))
}

/// Whether the round may search `portal`, given the sources the user picked (empty: all of them).
/// Opt-in sites need to be picked by name; other portals follow the usual rule.
pub fn searched(portal: &str, sources: &[String]) -> bool {
    let picked = sources.iter().any(|s| s == portal);
    match sign_in_portal(portal) {
        Some(p) if p.opt_in => picked,
        _ => sources.is_empty() || picked,
    }
}

/// The sign-in pages of the opt-in sites the user picked, for the Login Browser.
pub fn login_urls_for(sources: &[String]) -> Vec<&'static str> {
    SIGN_IN_PORTALS.iter().filter(|p| p.opt_in && sources.iter().any(|s| s == p.portal)).map(|p| p.login_url).collect()
}

/// A title as a path segment: ASCII, lowercase, words joined by `-` ("Siber Güvenlik Uzmanı" →
/// "siber-guvenlik-uzmani").
pub fn slug(title: &str) -> String {
    let folded = ascii_fold(title).to_lowercase();
    let mut out = String::new();
    for c in folded.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// The search page for one of the user's own job titles on `portal`. `turkey`: the user lives in
/// Turkey; `country` is their country as written in the profile. `None` for a site without a search
/// by title (Youthall has one list) or an unknown portal.
pub fn search_url(portal: &str, title: &str, turkey: bool, country: &str) -> Option<String> {
    let slug = slug(title);
    if slug.is_empty() {
        return None;
    }
    Some(match portal {
        "indeed" if turkey => format!("https://tr.indeed.com/jobs?q={}&sort=date", quote_plus(title)),
        "indeed" => match indeed_site(country) {
            Some(site) => format!("https://{site}.indeed.com/jobs?q={}&sort=date", quote_plus(title)),
            None => {
                format!("https://www.indeed.com/jobs?q={}&l={}&sort=date", quote_plus(title), quote_plus(country))
            }
        },
        "yenibiris" => format!("https://www.yenibiris.com/is-ilanlari?q={}", quote_plus(title)),
        "secretcv" => format!("https://www.secretcv.com/is-ilanlari/{slug}-is-ilanlari"),
        "xing" => format!("https://www.xing.com/jobs/search?keywords={}", quote(title)),
        "stepstone" => format!("https://www.stepstone.de/jobs/{slug}"),
        "wttj" => format!("https://www.welcometothejungle.com/en/jobs?query={}", quote(title)),
        "wellfound" => format!("https://wellfound.com/role/{slug}"),
        _ => return None,
    })
}

/// Indeed's country sites (`<code>.indeed.com`): searching the US site with another country as the
/// place finds next to nothing, so a country with its own site is searched there.
const INDEED_SITES: [(&str, &str); 24] = [
    ("germany", "de"),
    ("deutschland", "de"),
    ("united kingdom", "uk"),
    ("uk", "uk"),
    ("england", "uk"),
    ("netherlands", "nl"),
    ("france", "fr"),
    ("spain", "es"),
    ("italy", "it"),
    ("poland", "pl"),
    ("austria", "at"),
    ("switzerland", "ch"),
    ("ireland", "ie"),
    ("belgium", "be"),
    ("sweden", "se"),
    ("denmark", "dk"),
    ("norway", "no"),
    ("finland", "fi"),
    ("portugal", "pt"),
    ("canada", "ca"),
    ("united arab emirates", "ae"),
    ("india", "in"),
    ("australia", "au"),
    ("singapore", "sg"),
];

/// The Indeed country site for `country` (as written in the profile), if it has one of its own.
fn indeed_site(country: &str) -> Option<&'static str> {
    let key = ascii_fold(country.trim()).to_lowercase();
    INDEED_SITES.iter().find(|(name, _)| *name == key).map(|(_, site)| *site)
}

/// The searches on `portal` that need no job title (Youthall's list of openings).
pub fn fixed_searches(portal: &str) -> &'static [(&'static str, &'static str)] {
    match portal {
        "youthall" => &[("Youthall · İş ilanları", "https://www.youthall.com/tr/is-ilanlari/")],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains() {
        assert!(on_domain("indeed.com", "indeed.com"));
        assert!(on_domain("tr.indeed.com", "indeed.com"));
        assert!(!on_domain("notindeed.com", "indeed.com"));
        assert!(!on_domain("indeed.com.evil.example", "indeed.com"));
        assert_eq!(portal_for_host("www.stepstone.de").map(|p| p.portal), Some("stepstone"));
        assert_eq!(portal_for_host("app.welcometothejungle.com").map(|p| p.portal), Some("wttj"));
        assert_eq!(portal_for_host("example.com"), None);
    }

    #[test]
    fn opt_in_sites_need_to_be_picked() {
        let none: Vec<String> = Vec::new();
        let picked = vec!["xing".to_string(), "linkedin".to_string()];
        assert!(searched("indeed", &none) && searched("linkedin", &none));
        assert!(!searched("xing", &none) && !searched("wellfound", &none));
        assert!(searched("xing", &picked) && searched("linkedin", &picked));
        assert!(!searched("indeed", &picked) && !searched("stepstone", &picked));
        assert_eq!(login_urls_for(&picked), ["https://login.xing.com/"]);
        assert!(login_urls_for(&none).is_empty());
    }

    #[test]
    fn search_pages() {
        assert_eq!(slug("Siber Güvenlik Uzmanı"), "siber-guvenlik-uzmani");
        assert_eq!(slug("  C++ / Embedded  "), "c-embedded");
        let url = |p: &str| search_url(p, "Security Engineer", true, "Turkey").unwrap();
        assert_eq!(url("indeed"), "https://tr.indeed.com/jobs?q=Security+Engineer&sort=date");
        assert_eq!(url("yenibiris"), "https://www.yenibiris.com/is-ilanlari?q=Security+Engineer");
        assert_eq!(url("secretcv"), "https://www.secretcv.com/is-ilanlari/security-engineer-is-ilanlari");
        assert_eq!(url("xing"), "https://www.xing.com/jobs/search?keywords=Security%20Engineer");
        assert_eq!(url("stepstone"), "https://www.stepstone.de/jobs/security-engineer");
        assert_eq!(url("wttj"), "https://www.welcometothejungle.com/en/jobs?query=Security%20Engineer");
        assert_eq!(url("wellfound"), "https://wellfound.com/role/security-engineer");
        // A country with its own Indeed site is searched there; others on the US site, by place.
        assert_eq!(
            search_url("indeed", "Security Engineer", false, "Germany").unwrap(),
            "https://de.indeed.com/jobs?q=Security+Engineer&sort=date"
        );
        assert_eq!(
            search_url("indeed", "Security Engineer", false, " United Kingdom ").unwrap(),
            "https://uk.indeed.com/jobs?q=Security+Engineer&sort=date"
        );
        assert_eq!(
            search_url("indeed", "Security Engineer", false, "Azerbaijan").unwrap(),
            "https://www.indeed.com/jobs?q=Security+Engineer&l=Azerbaijan&sort=date"
        );
        assert_eq!(search_url("youthall", "Security Engineer", true, "Turkey"), None);
        assert_eq!(search_url("wellfound", "???", true, "Turkey"), None);
        assert_eq!(fixed_searches("youthall").len(), 1);
    }
}
