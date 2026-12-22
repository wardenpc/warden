//! Debloat for gaming-only PCs (maintainer decision 2026-12-14, with four
//! conditions: only what is known to be safe; explain what it does and what
//! stops working; restore or re-add guidance; and a standing warning that it
//! is for gaming-only PCs and has a cost).
//!
//! A fixed, sourced catalogue (`research_notes/debloat-identifiers.md`), never
//! a script. An item is offered only when it changes something real on this
//! PC: an app that's installed, a service that's set to start automatically or
//! is running, a policy that isn't set yet. A service that only starts on
//! demand gains nothing from being disabled, so it isn't offered (no placebo
//! changes). This module is pure: `probe` reads the state, the helper changes
//! services and policies, and apps are removed for the current user only.

pub mod probe;

/// How strongly Warden suggests removing or turning it off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Documented identifier and restore; nothing in the gaming stack depends on
    /// it; almost no gaming-PC user loses something they use.
    Recommended,
    /// Fine only if you don't use the feature; the item says what stops working.
    Situational,
}

impl Class {
    pub fn label(self) -> &'static str {
        match self {
            Class::Recommended => "Recommended",
            Class::Situational => "Situational",
        }
    }
}

/// Service start types (registry `Start`, plus the delayed-start flag).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartType {
    Automatic,
    AutomaticDelayed,
    Manual,
    Disabled,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    /// A Store app removed for the current user only. Restore: reinstall from
    /// the Store (`store_id`), or winget where it resolves. `None`: Microsoft
    /// has retired the app and it can't be reinstalled (Cortana, Skype).
    /// Removal deletes the app's local data either way. `family` is the
    /// package family name (`<package>_<publisher id>`) the probe looks up.
    App { package: &'static str, family: &'static str, store_id: Option<&'static str> },
    /// Services set to `target`; Warden records each one's start type first
    /// and puts exactly that back.
    Service { names: &'static [&'static str], target: StartType },
    /// A documented machine policy (HKLM REG_DWORD). Restore removes the value
    /// or puts back the one recorded.
    Policy { path: &'static str, name: &'static str, value: u32 },
}

/// When an item can be offered on this PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// Whenever it's present and not done yet.
    Present,
    /// Only when a service is set to start automatically or is running.
    AutoOrRunning,
    /// Only when no printer other than Windows' built-in virtual ones exists.
    NoRealPrinter,
    /// Only on editions where Microsoft documents the policy (Pro and above).
    ProEdition,
    /// An app Windows includes on Home only (Family Safety): offered only when
    /// it's installed and this PC runs Home.
    HomeEdition,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Item {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    pub class: Class,
    pub gate: Gate,
    /// What it is and what it's for.
    pub what: &'static str,
    /// What stops working, including the non-obvious.
    pub loses: &'static str,
    /// The honest benefit (usually small or unmeasured).
    pub benefit: &'static str,
    /// How it comes back.
    pub restore: &'static str,
    pub needs_admin: bool,
    pub sources: &'static [&'static str],
}

/// Not offered, but explained, so the user knows why and where Windows itself
/// controls it.
#[derive(Debug, PartialEq, Eq)]
pub struct Explained {
    pub name: &'static str,
    pub why: &'static str,
}

/// This PC's situation for one item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Warden changed it and holds the original: the value can be restored
    /// exactly (an absent value is removed again). For a policy, a key Warden
    /// had to create may remain, empty.
    ChangedByWarden,
    /// Warden can do it here.
    Available,
    /// Already removed, off or set as Warden would set it.
    Done(String),
    /// Present, but changing it gains nothing here (and why).
    NothingToGain(String),
    /// Doesn't apply to this PC (and why).
    NotApplicable(String),
    /// Warden couldn't read the state.
    Unknown(String),
}

/// One installed service as the probe saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Svc {
    pub name: String,
    pub start: StartType,
    pub running: bool,
}

/// What the probe read. Each part fails on its own.
#[derive(Clone, Debug, Default)]
pub struct State {
    /// Package names installed for the current user.
    pub apps: Option<Result<Vec<String>, String>>,
    pub services: Option<Result<Vec<Svc>, String>>,
    /// Printers that aren't Windows' virtual ones.
    pub real_printers: Option<Result<Vec<String>, String>>,
    /// Policy values that are set: (path, name, value).
    pub policies: Vec<(String, String, Option<u32>)>,
    /// `EditionID` from the registry: Core (Home), Professional, Enterprise...
    pub edition: Option<String>,
    /// The Windows build number.
    pub windows_build: Option<u32>,
    /// Service and policy items Warden changed (it holds their originals).
    pub changed_by_warden: Vec<String>,
}

/// First build Microsoft documents the Widgets policy for (Windows 11 21H2).
const WIDGETS_POLICY_BUILD: u32 = 22000;

/// Is this item worth offering here?
pub fn assess(item: &Item, s: &State) -> Offer {
    if s.changed_by_warden.iter().any(|id| id == item.id) {
        return Offer::ChangedByWarden;
    }
    match &item.kind {
        Kind::App { package, .. } => match &s.apps {
            Some(Ok(apps)) if apps.iter().any(|a| a.eq_ignore_ascii_case(package)) => {
                if item.gate == Gate::HomeEdition && !home_edition(s.edition.as_deref()) {
                    Offer::NotApplicable(
                        "Windows includes it on Home only. On this edition it was installed on purpose, so Warden \
                         leaves it. Settings > Apps can uninstall it."
                            .into(),
                    )
                } else {
                    Offer::Available
                }
            }
            Some(Ok(_)) => Offer::NotApplicable("Not installed for your account.".into()),
            Some(Err(e)) => Offer::Unknown(e.clone()),
            None => Offer::Unknown("Not checked yet.".into()),
        },
        Kind::Service { names, target } => assess_services(item, names, *target, s),
        Kind::Policy { path, name, value } => {
            if item.gate == Gate::ProEdition && !pro_or_above(s.edition.as_deref()) {
                return Offer::NotApplicable(
                    "Microsoft documents this policy for Pro, Enterprise and Education only. On Home, turn \
                     Widgets off in Settings > Personalization > Taskbar."
                        .into(),
                );
            }
            if s.windows_build.is_none_or(|b| b < WIDGETS_POLICY_BUILD) {
                return Offer::NotApplicable("Microsoft documents this policy for Windows 11 only.".into());
            }
            let current = s.policies.iter().find(|(p, n, _)| p == path && n == name).and_then(|(_, _, v)| *v);
            if current == Some(*value) {
                Offer::Done("The policy is already set.".into())
            } else {
                Offer::Available
            }
        }
    }
}

fn assess_services(item: &Item, names: &[&str], target: StartType, s: &State) -> Offer {
    let svcs = match &s.services {
        Some(Ok(v)) => v,
        Some(Err(e)) => return Offer::Unknown(e.clone()),
        None => return Offer::Unknown("Not checked yet.".into()),
    };
    let present: Vec<&Svc> = svcs.iter().filter(|v| names.iter().any(|n| v.name.eq_ignore_ascii_case(n))).collect();
    if present.is_empty() {
        return Offer::NotApplicable("Not installed on this PC.".into());
    }
    let done = |v: &Svc| v.start == target || v.start == StartType::Disabled;
    if present.iter().all(|v| done(v)) {
        return Offer::Done(if target == StartType::Manual {
            "Already set to start only when needed.".into()
        } else {
            "Already disabled.".into()
        });
    }
    match item.gate {
        Gate::AutoOrRunning => {
            let costs = present
                .iter()
                .any(|v| v.running || matches!(v.start, StartType::Automatic | StartType::AutomaticDelayed));
            if costs {
                Offer::Available
            } else {
                Offer::NothingToGain(
                    "It starts only when something asks for it and isn't running, so disabling it frees nothing."
                        .into(),
                )
            }
        }
        Gate::NoRealPrinter => match &s.real_printers {
            Some(Ok(p)) if p.is_empty() => Offer::Available,
            Some(Ok(p)) => {
                Offer::NotApplicable(format!("A printer is installed ({}). Printing needs this service.", p.join(", ")))
            }
            Some(Err(e)) => Offer::Unknown(e.clone()),
            None => Offer::Unknown("Not checked yet.".into()),
        },
        Gate::Present | Gate::ProEdition | Gate::HomeEdition => Offer::Available,
    }
}

/// Pro, Enterprise or Education (Microsoft's policy documentation lists these),
/// from `EditionID`: "Core..." is Home.
fn pro_or_above(edition: Option<&str>) -> bool {
    edition
        .is_some_and(|e| ["Professional", "Enterprise", "Education", "IoTEnterprise"].iter().any(|k| e.starts_with(k)))
}

/// Home, from `EditionID`: Core, CoreN, CoreSingleLanguage, CoreCountrySpecific.
fn home_edition(edition: Option<&str>) -> bool {
    edition.is_some_and(|e| e.starts_with("Core"))
}

/// Can the user get the app back? False for apps Microsoft has retired (no
/// Store page), and for anything that isn't an app.
pub fn reinstallable(item: &Item) -> bool {
    matches!(item.kind, Kind::App { store_id: Some(_), .. })
}

// ---------------------------------------------------------------------------
// Catalogue (research_notes/debloat-identifiers.md, rows cited by number)
// ---------------------------------------------------------------------------

const MS_REMOVABLE: &str = "https://support.microsoft.com/en-us/servicing/os/windows/docs/2025/08/policy-based-removal-of-pre-installed-microsoft-store-apps";
const MS_SERVICES: &str = "https://learn.microsoft.com/en-us/windows/iot/iot-enterprise/optimize/services";
const MS_WINDOWS_AI: &str = "https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-windowsai";
const MS_DEPRECATED: &str = "https://learn.microsoft.com/en-us/windows/whats-new/deprecated-features";
/// Remove-AppxPackage deletes the app's data (`-PreserveApplicationData` is
/// for development registrations only).
const MS_REMOVE_APPX: &str = "https://learn.microsoft.com/en-us/powershell/module/appx/remove-appxpackage";
const APP_RESTORE: &str = "Reinstall it from the Microsoft Store (Warden links to it). Removal is for your account \
                           only. Anything the app kept only on this PC is deleted with it and doesn't come back.";
/// The restore text of an app with no Store id. The confirmation says it too.
pub const RETIRED: &str = "Microsoft has retired this app. It can't be reinstalled, and it no longer works.";
const NO_GAIN: &str = "No measurement exists for removing this app alone. It saves disk space and the app's \
                       background updates.";

#[allow(clippy::too_many_arguments)] // one call per catalogue row; named fields would repeat the shared text
const fn app(
    id: &'static str,
    name: &'static str,
    package: &'static str,
    family: &'static str,
    store_id: Option<&'static str>,
    class: Class,
    what: &'static str,
    loses: &'static str,
    sources: &'static [&'static str],
) -> Item {
    Item {
        id,
        name,
        kind: Kind::App { package, family, store_id },
        class,
        gate: Gate::Present,
        what,
        loses,
        benefit: NO_GAIN,
        restore: match store_id {
            Some(_) => APP_RESTORE,
            None => RETIRED,
        },
        needs_admin: false,
        sources,
    }
}

pub static CATALOGUE: &[Item] = &[
    // Apps, Recommended: on Microsoft's own removable list (#1-5, #32).
    app(
        "app_news",
        "Microsoft News",
        "Microsoft.BingNews",
        "Microsoft.BingNews_8wekyb3d8bbwe",
        Some("9WZDNCRFHVFW"),
        Class::Recommended,
        "The News app.",
        "The News app only. News in Widgets is separate.",
        &[MS_REMOVABLE],
    ),
    app(
        "app_weather",
        "MSN Weather",
        "Microsoft.BingWeather",
        "Microsoft.BingWeather_8wekyb3d8bbwe",
        Some("9WZDNCRFJ3Q2"),
        Class::Recommended,
        "The Weather app.",
        "The Weather app only. Weather on the taskbar comes from Widgets.",
        &[MS_REMOVABLE],
    ),
    app(
        "app_solitaire",
        "Microsoft Solitaire Collection",
        "Microsoft.MicrosoftSolitaireCollection",
        "Microsoft.MicrosoftSolitaireCollection_8wekyb3d8bbwe",
        Some("9WZDNCRFHWD2"),
        Class::Recommended,
        "Solitaire, Spider, FreeCell and other card games.",
        "The games, and progress saved on this PC if you don't sign in.",
        &[MS_REMOVABLE, MS_REMOVE_APPX],
    ),
    app(
        "app_feedback",
        "Feedback Hub",
        "Microsoft.WindowsFeedbackHub",
        "Microsoft.WindowsFeedbackHub_8wekyb3d8bbwe",
        Some("9NBLGGH4R32N"),
        Class::Recommended,
        "Sends feedback and problem reports to Microsoft.",
        "Filing feedback, including for the Windows Insider Program.",
        &[MS_REMOVABLE],
    ),
    app(
        "app_clipchamp",
        "Clipchamp",
        "Clipchamp.Clipchamp",
        "Clipchamp.Clipchamp_yxz26nhyzhsrt",
        Some("9P1J8S7CCWWT"),
        Class::Recommended,
        "A video editor.",
        "Editing videos in Clipchamp. Game Bar still records clips.",
        &[MS_REMOVABLE],
    ),
    app(
        "app_copilot",
        "Copilot",
        "Microsoft.Copilot",
        "Microsoft.Copilot_8wekyb3d8bbwe",
        Some("9NHT9RB2F4HD"),
        Class::Recommended,
        "The Microsoft Copilot app.",
        "The Copilot app. A Copilot key on the keyboard does something else afterwards (configurable in \
         Settings).",
        &[MS_REMOVABLE, MS_WINDOWS_AI],
    ),
    // 0.8 (docs/research/0.8-debloat.md, A1-A3).
    app(
        "app_m365copilot",
        "Microsoft 365 Copilot",
        "Microsoft.MicrosoftOfficeHub",
        "Microsoft.MicrosoftOfficeHub_8wekyb3d8bbwe",
        Some("9WZDNCRD29V9"),
        Class::Recommended,
        "The Microsoft 365 Copilot app, which used to be called Office. It opens Office files and Microsoft's AI \
         chat.",
        "The Microsoft 365 Copilot app only. Word, Excel, PowerPoint and Outlook stay installed and keep working. \
         If your keyboard's Copilot key opens this app, choose another app for it in Settings.",
        &[MS_REMOVABLE, MS_WINDOWS_AI],
    ),
    // Retired: no Store page, so they can't be reinstalled. Only ever offered
    // where they're still installed (Windows 10 and older Windows 11).
    app(
        "app_cortana",
        "Cortana",
        "Microsoft.549981C3F5F10",
        "Microsoft.549981C3F5F10_8wekyb3d8bbwe",
        None,
        Class::Recommended,
        "The old Cortana assistant. Microsoft retired it in 2023, and it no longer works.",
        "Nothing that still works. Microsoft has retired this app, so it can't be reinstalled.",
        &[MS_DEPRECATED, "https://support.microsoft.com/help/4538965"],
    ),
    app(
        "app_skype",
        "Skype",
        "Microsoft.SkypeApp",
        "Microsoft.SkypeApp_kzf8qxf38zg5c",
        None,
        Class::Recommended,
        "Skype. Microsoft shut Skype down in May 2025.",
        "Nothing that still works. Skype can't sign in any more, and the app can't be reinstalled. Your Skype \
         contacts and chats moved to Teams Free if you signed in there.",
        &["https://support.microsoft.com/en-us/skype/skype-is-retiring-in-may-2025-what-you-need-to-know-2a7d2501-427f-485e-8be0-2068a9f90472"],
    ),
    // Apps, Situational: each loses something people use (#6, #20-23).
    app(
        "app_gethelp",
        "Get Help",
        "Microsoft.GetHelp",
        "Microsoft.GetHelp_8wekyb3d8bbwe",
        Some("9PKDZBMV1H3T"),
        Class::Situational,
        "Microsoft's help app. Windows 11's troubleshooters run through it.",
        "The built-in troubleshooters (Settings > System > Troubleshoot), such as audio, network and \
         Bluetooth, stop working.",
        &["https://support.microsoft.com/en-us/windows/deprecation-of-microsoft-support-diagnostic-tool-msdt-and-msdt-troubleshooters-0c5ac9a2-1600-4539-b9d0-069e71f9040a"],
    ),
    app(
        "app_snipping",
        "Snipping Tool",
        "Microsoft.ScreenSketch",
        "Microsoft.ScreenSketch_8wekyb3d8bbwe",
        Some("9MZ95KL8MR0L"),
        Class::Situational,
        "Screenshots and screen recordings.",
        "Win+Shift+S and the Print Screen key stop taking screenshots, and screen recording in Snipping \
         Tool goes. Game Bar capture (Win+Alt+PrtScn) still works, unless Game Bar capture is turned off, for \
         example by \"Disable Game DVR and Game Bar capture\" from an older version of Warden.",
        &[MS_REMOVABLE],
    ),
    app(
        "app_outlook",
        "Outlook (new)",
        "Microsoft.OutlookForWindows",
        "Microsoft.OutlookForWindows_8wekyb3d8bbwe",
        Some("9NRX63209R7B"),
        Class::Situational,
        "Windows' mail and calendar app, which replaced Mail and Calendar.",
        "Mail and Calendar, including calendar reminders.",
        &[MS_REMOVABLE],
    ),
    app(
        "app_teams",
        "Microsoft Teams",
        "MSTeams",
        "MSTeams_8wekyb3d8bbwe",
        Some("XP8BT8DW290MPQ"),
        Class::Situational,
        "Teams chat and calls, for personal, work and school accounts.",
        "Teams chat, calls and meetings on this PC, also with a work or school account.",
        &[MS_REMOVABLE],
    ),
    app(
        "app_phonelink",
        "Phone Link",
        "Microsoft.YourPhone",
        "Microsoft.YourPhone_8wekyb3d8bbwe",
        Some("9NMPJ99VJBWV"),
        Class::Situational,
        "Connects an Android phone or iPhone to the PC.",
        "Phone texts, calls, photos and notifications on the PC.",
        &["https://support.microsoft.com/en-us/help/4531605"],
    ),
    // 0.8 (docs/research/0.8-debloat.md, A4-A8).
    Item {
        benefit: "None for performance. It removes a tool scammers ask people to open so they can take control of \
                  the PC.",
        ..app(
            "app_quickassist",
            "Quick Assist",
            "MicrosoftCorporationII.QuickAssist",
            "MicrosoftCorporationII.QuickAssist_8wekyb3d8bbwe",
            Some("9P7BP5VNWKX5"),
            Class::Situational,
            "Lets someone see or control your PC over the internet to help you, or lets you help them.",
            "Getting or giving remote help with Quick Assist. If a friend or support person asks you to open Quick \
             Assist, you'll need to reinstall it first. Microsoft's security team suggests removing it if you \
             don't use it, because scammers ask people to open it.",
            &[
                MS_REMOVABLE,
                "https://www.microsoft.com/en-us/security/blog/2024/05/15/threat-actors-misusing-quick-assist-in-social-engineering-attacks-leading-to-ransomware/",
            ],
        )
    },
    Item {
        restore: "Reinstall it from the Microsoft Store (Warden links to it). Notes synced to your Microsoft account \
                  come back after you sign in; notes kept only on this PC don't.",
        ..app(
            "app_stickynotes",
            "Sticky Notes",
            "Microsoft.MicrosoftStickyNotes",
            "Microsoft.MicrosoftStickyNotes_8wekyb3d8bbwe",
            Some("9NBLGGH4QGHW"),
            Class::Situational,
            "Notes you can pin to the desktop.",
            "Sticky Notes. Notes saved only on this PC are deleted with the app. Notes synced to your Microsoft \
             account come back if you reinstall it and sign in.",
            &[
                MS_REMOVABLE,
                "https://support.microsoft.com/en-us/windows/apps/stickynotes/where-did-my-sticky-notes-go",
                MS_REMOVE_APPX,
            ],
        )
    },
    Item {
        restore: "Reinstall it from the Microsoft Store (Warden links to it). Your lists come back after you sign in.",
        ..app(
            "app_todo",
            "Microsoft To Do",
            "Microsoft.Todos",
            "Microsoft.Todos_8wekyb3d8bbwe",
            Some("9NBLGGH5R558"),
            Class::Situational,
            "Microsoft's to-do lists and reminders.",
            "To Do on this PC, including its reminder notifications. Your lists stay in your Microsoft account and \
             are still on your phone and the web.",
            &[MS_REMOVABLE],
        )
    },
    Item {
        gate: Gate::HomeEdition,
        restore: "Reinstall it from the Microsoft Store while Microsoft still lists it (Warden links to it).",
        ..app(
            "app_family",
            "Microsoft Family Safety",
            "MicrosoftCorporationII.MicrosoftFamily",
            "MicrosoftCorporationII.MicrosoftFamily_8wekyb3d8bbwe",
            Some("9PDJDJS743XF"),
            Class::Situational,
            "Microsoft's parental-controls app for Windows. Microsoft is retiring it.",
            "The Family Safety app on this PC. Manage family settings on the Family Safety phone app or at \
             account.microsoft.com/family instead. If a child uses this PC, leave it.",
            &[
                MS_DEPRECATED,
                "https://blogs.windows.com/windows-insider/2022/03/09/announcing-windows-11-insider-preview-build-22572/",
            ],
        )
    },
    Item {
        restore: "Reinstall it from the Microsoft Store (Warden links to it), but it no longer sends or receives \
                  mail. Mail and events saved only on this PC don't come back.",
        ..app(
            "app_mail",
            "Mail and Calendar",
            "microsoft.windowscommunicationsapps",
            "microsoft.windowscommunicationsapps_8wekyb3d8bbwe",
            Some("9WZDNCRFHVQM"),
            Class::Situational,
            "The old Mail and Calendar apps. Microsoft stopped them working at the end of 2024.",
            "Nothing that still syncs. Mail and events saved only on this PC are deleted with the app, so export \
             them first if you want to keep them (Microsoft explains how in Outlook's help).",
            &[
                "https://support.microsoft.com/en-us/office/windows-mail-calendar-and-people-become-outlook-773ecb94-5b16-4155-96e1-bc9afdc08e31",
                MS_REMOVE_APPX,
            ],
        )
    },
    // Services (#10 MapsBroker is Automatic by default; the rest only when
    // they're set to start automatically or are running).
    Item {
        id: "svc_maps",
        name: "Downloaded Maps Manager",
        kind: Kind::Service { names: &["MapsBroker"], target: StartType::Manual },
        class: Class::Recommended,
        gate: Gate::Present,
        what: "Manages offline maps for apps. Windows' Maps app has been retired.",
        loses: "Nothing for most people: set to Manual, it still starts when an app asks for offline maps.",
        benefit: "One fewer service started with Windows. No measurement exists.",
        restore: "Exact: Warden puts back the start type it recorded.",
        needs_admin: true,
        sources: &[MS_SERVICES, MS_DEPRECATED],
    },
    Item {
        id: "svc_spooler",
        name: "Print Spooler",
        kind: Kind::Service { names: &["Spooler"], target: StartType::Disabled },
        class: Class::Situational,
        gate: Gate::NoRealPrinter,
        what: "Runs all printing in Windows.",
        loses: "All printing, including Microsoft Print to PDF and the XPS writer, and adding a printer later \
                until you restore it.",
        benefit: "One fewer running service, and less attack surface (past PrintNightmare-type flaws). No \
                  performance measurement exists.",
        restore: "Exact: Warden puts back the start type it recorded. Printing works again after a restart.",
        needs_admin: true,
        sources: &[MS_SERVICES],
    },
    Item {
        id: "svc_retaildemo",
        name: "Retail Demo Service",
        kind: Kind::Service { names: &["RetailDemo"], target: StartType::Disabled },
        class: Class::Situational,
        gate: Gate::AutoOrRunning,
        what: "Store demo mode for PCs on display in shops.",
        loses: "Retail demo mode.",
        benefit: "Only when it is set to start with Windows; otherwise none.",
        restore: "Exact: Warden puts back the start type it recorded.",
        needs_admin: true,
        sources: &[MS_SERVICES],
    },
    Item {
        id: "svc_insider",
        name: "Windows Insider Service",
        kind: Kind::Service { names: &["wisvc"], target: StartType::Disabled },
        class: Class::Situational,
        gate: Gate::AutoOrRunning,
        what: "Windows Insider Program preview builds. Normal Windows updates don't use it.",
        loses: "Insider preview builds. Don't disable it if this PC is in the Insider Program.",
        benefit: "Only when it is set to start with Windows; otherwise none.",
        restore: "Exact: Warden puts back the start type it recorded.",
        needs_admin: true,
        sources: &[MS_SERVICES],
    },
    Item {
        id: "svc_wallet",
        name: "WalletService",
        kind: Kind::Service { names: &["WalletService"], target: StartType::Disabled },
        class: Class::Situational,
        gate: Gate::AutoOrRunning,
        what: "Wallet features for apps.",
        loses: "Wallet features in apps that use them (no common app is known to).",
        benefit: "Only when it is set to start with Windows; otherwise none.",
        restore: "Exact: Warden puts back the start type it recorded.",
        needs_admin: true,
        sources: &[MS_SERVICES],
    },
    Item {
        id: "svc_fax",
        name: "Fax",
        kind: Kind::Service { names: &["Fax"], target: StartType::Disabled },
        class: Class::Situational,
        gate: Gate::AutoOrRunning,
        what: "Sending and receiving faxes. Windows 11 no longer installs it by default.",
        loses: "Faxing.",
        benefit: "Only when it is set to start with Windows; otherwise none.",
        restore: "Exact: Warden puts back the start type it recorded.",
        needs_admin: true,
        sources: &[MS_SERVICES],
    },
    Item {
        id: "svc_geolocation",
        name: "Geolocation Service",
        kind: Kind::Service { names: &["lfsvc"], target: StartType::Disabled },
        class: Class::Situational,
        gate: Gate::AutoOrRunning,
        what: "Location for apps and Windows.",
        loses: "Location for apps, setting the time zone automatically, and Find my device. To stop apps \
                using your location, Settings > Privacy & security > Location does it per user.",
        benefit: "Only when it is set to start with Windows or is running; otherwise none.",
        restore: "Exact: Warden puts back the start type it recorded.",
        needs_admin: true,
        sources: &[
            MS_SERVICES,
            "https://support.microsoft.com/en-us/windows/windows-location-service-and-privacy-3a8eee0a-5b0b-dc07-eede-2a5ca1c49088",
        ],
    },
    Item {
        id: "svc_hotspot",
        name: "Windows Mobile Hotspot Service",
        kind: Kind::Service { names: &["icssvc"], target: StartType::Disabled },
        class: Class::Situational,
        gate: Gate::AutoOrRunning,
        what: "Shares this PC's internet connection as a Wi-Fi hotspot.",
        loses: "Mobile hotspot (Settings > Network & internet > Mobile hotspot).",
        benefit: "Only when it is set to start with Windows or is running; otherwise none.",
        restore: "Exact: Warden puts back the start type it recorded.",
        needs_admin: true,
        sources: &[MS_SERVICES],
    },
    // Policy (#19): documented for Pro and above.
    Item {
        id: "policy_widgets",
        name: "Widgets",
        kind: Kind::Policy { path: r"SOFTWARE\Policies\Microsoft\Dsh", name: "AllowNewsAndInterests", value: 0 },
        class: Class::Recommended,
        gate: Gate::ProEdition,
        what: "The Widgets board, and news and weather on the taskbar and lock screen.",
        loses: "Widgets and taskbar weather. Game Bar widgets are separate and keep working. It may take a \
                sign-out to disappear.",
        benefit: "Stops the Widgets background processes. No performance measurement exists.",
        restore: "Exact for the value: Warden puts back the value that was there before, or removes it if there \
                  was none. A policy key Warden had to create may remain, empty.",
        needs_admin: true,
        sources: &["https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-newsandinterests"],
    },
];

/// Looked at and deliberately not offered (research rows cited).
pub static EXPLAINED: &[Explained] = &[
    Explained {
        name: "Bluetooth and sensor services",
        why: "They start only when a device needs them. Without the hardware they don't run, so disabling \
              them gains nothing; with it, Bluetooth controllers, headsets and screen rotation stop working.",
    },
    Explained {
        name: "Diagnostic data",
        why: "A privacy setting, not a performance one. Windows sets it in Settings > Privacy & security > \
              Diagnostics & feedback. Warden never disables the DiagTrack service, which Windows Update \
              reporting uses. No measurement shows a performance gain from turning it off.",
    },
    // 0.8 research (docs/research/0.8-debloat.md, section 3).
    Explained {
        name: "Windows Search",
        why: "Windows pauses search indexing while a game runs in Game Mode, so turning Search off gains nothing \
              during play. It would make Start, Settings and File Explorer search slow or empty.",
    },
    Explained {
        name: "SysMain",
        why: "Microsoft says not to disable it. In a 2026 test, turning it off didn't help a 16 GB PC and made an \
              app open more than twice as slowly on a 4 GB one.",
    },
    Explained {
        name: "Delivery Optimization",
        why: "Windows Update's download service. By default it shares updates only with PCs on your own network, \
              and it slows its background downloads when you need the connection. Microsoft says not to disable \
              it.",
    },
    Explained {
        name: "Tips, Spotlight and suggested apps",
        why: "Windows' switches for these only work on Enterprise and Education. On Home and Pro, Settings > \
              Personalization and Settings > System > Notifications turn them off, and suggested apps can be \
              uninstalled in Settings > Apps.",
    },
    Explained {
        name: "Background apps",
        why: "Windows can stop all Store apps running in the background, but Microsoft warns it breaks \
              notifications and mail sync, and it would also affect Xbox apps. Settings > Apps > Installed apps > \
              an app > Advanced options sets it per app.",
    },
    Explained {
        name: "Edge startup boost",
        why: "Edge can start in the background at sign-in so it opens faster. Turn it off in Edge under Settings \
              > System and performance. Warden doesn't set Edge policies, because any policy makes Edge say it's \
              managed by an organization.",
    },
    Explained {
        name: "Windows AI services (Copilot+ PCs)",
        why: "Some Copilot+ PCs run Windows AI processes (WorkloadsSessionHost) that can use a lot of memory. \
              Microsoft offers no supported way to turn them off, so Warden doesn't.",
    },
    Explained {
        name: "Dev Home",
        why: "Microsoft turned Dev Home into Windows Advanced Settings, which the Advanced page in Settings uses. \
              Warden leaves it alone.",
    },
    Explained {
        name: "Recall",
        why: "Only on Copilot+ PCs, and off unless you turned it on. Settings > Privacy & security > Recall & \
              snapshots controls it.",
    },
    Explained {
        name: "Steps Recorder, Windows Media Player Legacy, Internet Explorer mode, Math Recognizer",
        why: "Optional Windows components that don't run unless used, so removing them frees only disk space. \
              Restoring them needs Windows Update, so it isn't exact. Settings > System > Optional features \
              removes them if you want to.",
    },
    Explained {
        name: "OneDrive",
        why: "Uninstall it from Settings > Apps > Installed apps if you don't use it. Check first that your \
              Desktop, Documents and Pictures aren't kept in OneDrive and that no files are online-only.",
    },
    Explained {
        name: "Microsoft Edge, Bing Search, Widgets, the Store, Xbox and Game Bar",
        why: "Never removed: Windows, games or Warden itself depend on them (Game Bar detects games for Game \
              Mode; the Store reinstalls every app here; Windows Search uses Bing Search for web results, which \
              Windows' search settings can turn off). Warden's Widgets item turns Widgets off with a policy \
              instead of removing it.",
    },
];

/// Packages Warden never offers to remove (docs/research/0.8-debloat.md, 1a
/// and 2.0 step 4). Checked by a test against the catalogue and refused by
/// `remove_app` whatever asks.
pub static NEVER_OFFERED: &[&str] = &[
    // Windows Advanced Settings: the package kept Dev Home's name, and
    // Settings > System > Advanced depends on it.
    "Microsoft.Windows.DevHome",
    "Microsoft.BingSearch",
    // Widgets: the policy item turns it off with an exact restore.
    "MicrosoftWindows.Client.WebExperience",
    "Microsoft.WidgetsPlatformRuntime",
    "Microsoft.StartExperiencesApp",
    "MicrosoftWindows.CrossDevice",
    "Microsoft.Edge.GameAssist",
    "Microsoft.MicrosoftEdge",
    "Microsoft.MicrosoftEdge.Stable",
    "Microsoft.WindowsStore",
    "Microsoft.StorePurchaseApp",
    "Microsoft.DesktopAppInstaller",
    "Microsoft.GamingApp",
    "Microsoft.GamingServices",
    "Microsoft.XboxApp",
    "Microsoft.XboxIdentityProvider",
    "Microsoft.XboxGamingOverlay",
    "Microsoft.XboxGameOverlay",
    "Microsoft.Xbox.TCUI",
    "Microsoft.XboxSpeechToTextOverlay",
    // Don't-offer verdicts (1a, A9-A18): no gain, a one-way removal of an app
    // that may still work, user data, or an everyday tool. The research names
    // the first three packages; the rest are the commonly used names of those
    // apps. Third-party promoted apps (A20) aren't listed: their names vary by
    // build and region.
    "Microsoft.WindowsSoundRecorder",
    "Microsoft.PowerAutomateDesktop",
    "Microsoft.WindowsMaps",
    "Microsoft.MSPaint",
    "Microsoft.Microsoft3DViewer",
    "Microsoft.MixedReality.Portal",
    "Microsoft.Office.OneNote",
    "Microsoft.ZuneVideo",
    "Microsoft.People",
    "Microsoft.Getstarted",
    "Microsoft.Windows.Photos",
    "Microsoft.Paint",
    "Microsoft.WindowsNotepad",
    "Microsoft.WindowsCalculator",
    "Microsoft.WindowsCamera",
    "Microsoft.ZuneMusic",
    "Microsoft.WindowsTerminal",
    "Microsoft.WindowsAlarms",
];

// ---------------------------------------------------------------------------
// Changing services and the policy: through the tweak engine
// ---------------------------------------------------------------------------
//
// A service's start type and the Widgets policy are registry values under
// HKLM, so they go through the same audited path as tweaks: the original is
// recorded before the write, the write is verified, Revert keeps a value
// someone changed later (C3), History records it, and Undo everything and the
// uninstaller restore it. The tweak engine asks here for the ids it doesn't
// know; apps never come through it (they're removed in the user's own account).

const SERVICES: &str = r"SYSTEM\CurrentControlSet\Services";

/// One HKLM DWORD Warden writes: (path, value name, data).
pub type RegDword = (String, &'static str, u32);

fn start_value(t: StartType) -> u32 {
    match t {
        StartType::Automatic | StartType::AutomaticDelayed => 2,
        StartType::Manual => 3,
        StartType::Disabled => 4,
    }
}

fn changeable(id: &str) -> Option<&'static Item> {
    CATALOGUE.iter().find(|i| i.id == id && !matches!(i.kind, Kind::App { .. }))
}

/// The HKLM values a service or policy item writes: (path, name, DWORD). A
/// service that isn't installed is refused, so Warden never creates a service
/// key. None: not a debloat service or policy.
pub fn reg_values(id: &str) -> Option<Result<Vec<RegDword>, String>> {
    let item = changeable(id)?;
    Some(match item.kind {
        Kind::Service { names, target } => names
            .iter()
            .map(|n| {
                let path = format!(r"{SERVICES}\{n}");
                let exists = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(&path).is_ok();
                if exists {
                    Ok((path, "Start", start_value(target)))
                } else {
                    Err(format!("The {n} service isn't installed on this PC, so there's nothing to change."))
                }
            })
            .collect(),
        Kind::Policy { path, name, value } => Ok(vec![(path.to_string(), name, value)]),
        Kind::App { .. } => unreachable!("changeable() excludes apps"),
    })
}

/// Is this the start type of one of `id`'s services? Unlike [`reg_values`]
/// it doesn't look at this PC, so the record of a service that has been
/// removed since can still be recognised.
pub fn is_service_value(id: &str, path: &str, name: &str) -> bool {
    let Some(Item { kind: Kind::Service { names, .. }, .. }) = changeable(id) else {
        return false;
    };
    name.eq_ignore_ascii_case("Start") && names.iter().any(|n| path.eq_ignore_ascii_case(&format!(r"{SERVICES}\{n}")))
}

/// Is `id` a service or policy item? They only ever write machine-wide values.
pub fn is_machine_item(id: &str) -> bool {
    changeable(id).is_some()
}

/// Every service and policy item (what the tweak engine changes).
pub fn machine_ids() -> impl Iterator<Item = &'static str> {
    CATALOGUE.iter().map(|i| i.id).filter(|id| is_machine_item(id))
}

/// The tweak engine's description of a service or policy item.
pub fn tweak_info(id: &str) -> Option<crate::tweaks::TweakInfo> {
    use crate::tweaks::{Category, Tier, TweakClass, TweakInfo};
    let item = changeable(id)?;
    let description = match item.kind {
        Kind::Service { target: StartType::Manual, .. } => {
            "Debloat: sets the service to start only when needed (start type Manual). Takes effect after a restart."
        }
        Kind::Service { .. } => "Debloat: disables the service (start type Disabled). Takes effect after a restart.",
        _ => "Debloat: sets Microsoft's documented policy that turns it off. Takes effect after signing out.",
    };
    Some(TweakInfo {
        id: item.id,
        name: item.name,
        description,
        impact: "Debloat",
        category: Category::Performance,
        needs_admin: true,
        needs_reboot: true,
        class: TweakClass::Situational,
        tier: Tier::Advanced,
        applies_to: "Gaming-only PCs",
        rationale: item.benefit,
        advantages: item.benefit,
        downsides: item.loses,
    })
}

/// Is `id` a catalogue app? (History: its removal is one-way for Warden.)
pub fn is_app_id(id: &str) -> bool {
    CATALOGUE.iter().any(|i| i.id == id && matches!(i.kind, Kind::App { .. }))
}

/// How to get a removed app back, if there is a way (History's note).
pub fn app_back(id: &str) -> &'static str {
    if CATALOGUE.iter().any(|i| i.id == id && reinstallable(i)) {
        "Reinstall it from the Microsoft Store to get it back."
    } else {
        "Microsoft has retired this app, so it can't be reinstalled."
    }
}

/// Remove a catalogue app for the signed-in user. Runs in the window's own
/// process, never in the administrator helper, and refuses when Warden runs
/// as a different account from the one signed in (the app would be removed
/// from that account instead). Checks afterwards that it is gone, and records
/// it in History (restored by reinstalling from the Store, not by Warden).
pub fn remove_app(id: &str) -> Result<(), String> {
    let item = CATALOGUE.iter().find(|i| i.id == id).ok_or_else(|| format!("Unknown item '{id}'"))?;
    let Kind::App { package, store_id, .. } = item.kind else {
        return Err(format!("{} isn't an app.", item.name));
    };
    if NEVER_OFFERED.iter().any(|p| p.eq_ignore_ascii_case(package)) {
        return Err(format!("Warden never removes {package}."));
    }
    if crate::util::runs_as_other_account() {
        return Err("Warden is running as a different account from the one signed in, so it won't remove apps: \
                    they would be removed from that account instead."
            .into());
    }
    match remove_package(package)? {
        Removal::Removed => {
            crate::history::record_applied(
                crate::history::ChangeKind::Tweak,
                item.id,
                item.name,
                history_note(store_id),
                "Installed",
                "Removed",
                false,
                false,
            );
            Ok(())
        }
        Removal::Absent => Err("It isn't installed for your account any more.".into()),
        Removal::Still => Err("Windows reported no error, but the app is still installed.".into()),
    }
}

/// The History note for a removed app: where to get it back, if anywhere.
fn history_note(store_id: Option<&str>) -> &'static str {
    match store_id {
        Some(_) => "Debloat: removed the app for your account. Reinstall it from the Microsoft Store to get it back.",
        None => "Debloat: removed the app for your account. Microsoft has retired it, so it can't be reinstalled.",
    }
}

/// What removing a package for the current account did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Removal {
    Removed,
    Absent,
    Still,
}

/// Remove `package` for the current account and check it is gone. Only
/// `remove_app` (catalogue packages) and the Sandbox e2e test call this; the
/// name is checked anyway because it goes into a PowerShell script.
pub(crate) fn remove_package(package: &str) -> Result<Removal, String> {
    if package.is_empty() || !package.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') {
        return Err(format!("'{package}' isn't a package name"));
    }
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n\
         $p = @(Get-AppxPackage -Name '{package}')\n\
         if ($p.Count -eq 0) {{ 'absent'; exit }}\n\
         $p | Remove-AppxPackage\n\
         if (@(Get-AppxPackage -Name '{package}').Count -eq 0) {{ 'removed' }} else {{ 'still' }}"
    );
    let out = crate::util::powershell_timeout(&script, std::time::Duration::from_secs(180))
        .map_err(|e| format!("Windows couldn't remove it ({e}). Nothing else was changed."))?;
    Ok(match out.trim() {
        "removed" => Removal::Removed,
        "absent" => Removal::Absent,
        _ => Removal::Still,
    })
}

#[cfg(test)]
mod tests;
