//! What only the person at this Mac may do: Touch ID or the Mac's password,
//! then the call it was for. The first time, this Mac is approved for the
//! account: by an emailed code, or from a Mac that already is.
use pm_environment::{here, words::COMPUTER};
use super::form::Form;
use crate::{
    dialogs::{Button, DialogId, Field, NativePiece, Surface, WindowId},
    sheets::from_surface,
};
use gpui::App;
use pm_cloud_client::{
    Cloud, Error,
    person::{Action, Keys, NoKey, NoYes, Person, Proof},
    wire::people::{CodeApproves, Mac, MacState},
};
use pm_design::Tokens;
use pm_kernel::error::local;
use std::{cell::RefCell, rc::Rc, sync::Arc};

/// Where a yes is asked for.
#[derive(Clone)]
pub struct At {
    pub window: pm_shell::OsWindow,
    pub tokens: Tokens,
}
type Call<T> = Arc<dyn Fn(&Cloud, Proof) -> Result<T, Error> + Send + Sync>;
type Done<T> = Box<dyn FnOnce(Result<T, String>, &mut App)>;

/// Asks the person to agree to `action` ("Powermove is trying to `reason`"),
/// then does `call`. `done` gets its answer, or why nothing was done.
pub fn agreed<T: Send + 'static>(
    at: At,
    action: Action,
    reason: &str,
    cx: &mut App,
    call: impl Fn(&Cloud, Proof) -> Result<T, Error> + Send + Sync + 'static,
    done: impl FnOnce(Result<T, String>, &mut App) + 'static,
) {
    ask(at, action, reason.to_owned(), Arc::new(call), Box::new(done), true, cx);
}
/// This Mac's keys, those a push and a pull sign with, and whose they are.
/// `None` before the account is known.
pub(super) fn person(cx: &mut App) -> Option<(String, Keys)> {
    #[cfg(debug_assertions)]
    if super::fake::cloud().is_some() {
        return Some((super::fake::ME.into(), super::fake::keys()));
    }
    let account = crate::cloud::account_id(cx)?;
    let profile = cx.try_global::<super::Collab>()?.profile.clone();
    let keys = crate::sharing::keys(&profile, &account, cx);
    Some((account, keys))
}
/// Who is signed in, by the id the cloud gives them.
pub fn account(cx: &App) -> Option<String> {
    #[cfg(debug_assertions)]
    if super::fake::cloud().is_some() {
        return Some(super::fake::ME.into());
    }
    crate::cloud::account_id(cx)
}
/// The answer of one try.
enum Tried<T> {
    Done(T),
    /// This Mac has to be approved first.
    Approve(Mac, CodeApproves),
    No(String),
}
fn ask<T: Send + 'static>(
    at: At,
    action: Action,
    reason: String,
    call: Call<T>,
    done: Done<T>,
    may_approve: bool,
    cx: &mut App,
) {
    let Some((account, keys)) = person(cx) else {
        return done(Err("Powermove is still reading your account. Try again.".into()), cx);
    };
    let (sent, why, answer) = (action.clone(), reason.clone(), call.clone());
    let name = mac_name();
    let try_it = move |cloud: &Cloud| {
        let person = Person { cloud, account: &account, keys: &keys };
        Ok(match person.yes(&sent, &why) {
            Ok(proof) => match answer(cloud, proof) {
                Ok(done) => Tried::Done(done),
                Err(error) => Tried::No(super::why(&error)),
            },
            Err(NoYes::NotApproved { mac: Some(mac), code }) => Tried::Approve(mac, code),
            Err(NoYes::NotApproved { mac: None, code }) => match person.add(&name) {
                Ok(mac) => Tried::Approve(mac, code),
                Err(why) => Tried::No(said(&why)),
            },
            Err(why) => Tried::No(said(&why)),
        })
    };
    super::run(cx, try_it, move |tried, cx| match tried {
        Ok(Tried::Done(answer)) => done(Ok(answer), cx),
        Ok(Tried::No(why)) => done(Err(why), cx),
        Err(error) => done(Err(super::why(&error)), cx),
        Ok(Tried::Approve(..)) if !may_approve => {
            done(Err(local("This Mac can’t approve things for your account yet.").into_owned()), cx)
        }
        // Known already, as when it was added just now.
        Ok(Tried::Approve(mac, _)) if mac.state == MacState::Approved => {
            ask(at, action, reason, call, done, false, cx)
        }
        Ok(Tried::Approve(mac, code)) => approve_this_mac(at.clone(), mac, code, cx, move |yes, cx| {
            match yes {
                true => ask(at, action, reason, call, done, false, cx),
                false => done(Err(said(&NoYes::Key(NoKey::Refused))), cx),
            }
        }),
    });
}
/// Makes sure this Mac can approve things, before a push or a pull that will
/// ask for the yes itself.
pub fn ready(at: At, cx: &mut App, done: impl FnOnce(Result<(), String>, &mut App) + 'static) {
    let refused = || said(&NoYes::Key(NoKey::Refused));
    approve(at, cx, move |yes, cx| done(yes.and_then(|yes| yes.then_some(()).ok_or_else(refused)), cx));
}
/// Has the person approve this Mac, unless they did. `false`: not now.
pub fn approve(at: At, cx: &mut App, done: impl FnOnce(Result<bool, String>, &mut App) + 'static) {
    let Some((account, keys)) = person(cx) else {
        return done(Err("Powermove is still reading your account. Try again.".into()), cx);
    };
    let name = mac_name();
    let look = move |cloud: &Cloud| {
        let person = Person { cloud, account: &account, keys: &keys };
        Ok(person.mac().and_then(|(mac, code)| match mac {
            Some(mac) => Ok((mac, code)),
            None => Ok((person.add(&name)?, code)),
        }))
    };
    super::run(cx, look, move |answer, cx| match answer {
        Ok(Ok((mac, _))) if mac.state == MacState::Approved => done(Ok(true), cx),
        Ok(Ok((mac, code))) => approve_this_mac(at, mac, code, cx, move |yes, cx| done(Ok(yes), cx)),
        Ok(Err(why)) => done(Err(said(&why)), cx),
        Err(error) => done(Err(super::why(&error)), cx),
    });
}
fn said(why: &NoYes) -> String {
    match why {
        NoYes::Cloud(error) => super::why(error),
        why => why.to_string(),
    }
}
/// What the list of another computer shows this one as.
#[allow(deprecated)] // Nothing else gives the name System Settings shows.
pub fn mac_name() -> String {
    #[cfg(target_os = "macos")]
    let name = objc2_foundation::NSHost::currentHost().localizedName();
    #[cfg(not(target_os = "macos"))]
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok();
    let name = name.map(|n| n.to_string()).unwrap_or_default();
    let name: String = name.trim().chars().take(80).collect();
    let what = if cfg!(target_os = "macos") { "Mac" } else { "Linux computer" };
    if name.is_empty() { what.into() } else { name }
}
/// `4f09 c2a7 1be3`, as both Macs show it.
pub fn fingerprint(text: &str) -> String {
    let digits: Vec<char> = text.chars().collect();
    digits.chunks(4).map(String::from_iter).collect::<Vec<_>>().join(" ")
}

const WHY: &str = here!("Inviting, joining and sharing code need Touch ID or this Mac’s password, so nothing else can do them for you. Your extensions stay the same on all the computers you approve.");
/// `brings`, what comes to this Mac with the yes, before [`WHY`].
fn why(brings: &str) -> String {
    format!("{brings}\n\n{WHY}").trim_start().to_owned()
}

/// The sheet for a Mac an emailed code lets in at once.
fn code_surface(email: &str, brings: &str) -> Surface {
    let mut code = Field::new("code", "Code", NativePiece::TextField, vec![String::new()]);
    code.placeholder = Some("123456");
    code.description = Some(format!("Sent to {email}."));
    let mut sheet = sheet(here!("Approve This Mac"), vec![code], "Approve");
    sheet.line = Some(why(brings));
    enable(&mut sheet, false);
    sheet
}
/// The sheet for a Mac that another has to let in.
fn wait_surface(mac: &Mac, brings: &str) -> Surface {
    let mut sheet = sheet(here!("Approve This Mac"), vec![], "Check Again");
    let here = format!(
        "On a computer you already use, open Settings › Account and, under Approved Computers, approve “{}” if it shows {}.",
        mac.name,
        fingerprint(&mac.fingerprint)
    );
    let line = match mac.usable_at.filter(|_| mac.state == MacState::Waiting) {
        Some(at) => format!(
            "This {COMPUTER} can approve things from {}. To use it sooner, approve it on a computer you already use.",
            super::day(at)
        ),
        None => here,
    };
    sheet.line = Some(format!("{}\n\n{line}", why(brings)));
    if mac.state == MacState::Asking {
        let email = Button {
            id: "email",
            label: "No Other Computer…",
            default: false,
            destructive: false,
            enabled: true,
        };
        sheet.buttons.insert(0, email);
    }
    sheet
}
fn sheet(title: &str, fields: Vec<Field>, action: &'static str) -> Surface {
    let (id, window) = (DialogId("approve-mac".into()), WindowId("collab".into()));
    let mut sheet = Surface::sheet(id, window, title, fields, action);
    if let Some(cancel) = sheet.buttons.iter_mut().find(|b| b.id == "cancel") {
        cancel.label = "Not Now";
    }
    sheet
}
fn enable(sheet: &mut Surface, enabled: bool) {
    if let Some(button) = sheet.buttons.iter_mut().find(|b| b.id == "apply") {
        button.enabled = enabled;
    }
}
fn approve_this_mac(
    at: At,
    mac: Mac,
    code: CodeApproves,
    cx: &mut App,
    done: impl FnOnce(bool, &mut App) + 'static,
) {
    let waiting = super::library::waiting(cx);
    let brings: Rc<str> = super::library::brings(&waiting).into();
    let done = move |yes: bool, cx: &mut App| {
        if yes {
            super::library::approved(waiting, cx);
        }
        done(yes, cx)
    };
    let done = Rc::new(RefCell::new(Some(done)));
    if code == CodeApproves::Now {
        code_sheet(at, mac, brings, cx, done);
    } else {
        wait_sheet(at, mac, brings, cx, done);
    }
}
type Once<F> = Rc<RefCell<Option<F>>>;
fn finish<F: FnOnce(bool, &mut App)>(done: &Once<F>, yes: bool, cx: &mut App) {
    let done = done.borrow_mut().take();
    if let Some(done) = done {
        done(yes, cx);
    }
}
fn code_sheet<F: FnOnce(bool, &mut App) + 'static>(at: At, mac: Mac, brings: Rc<str>, cx: &mut App, done: Once<F>) {
    let email = crate::cloud::identity(cx).unwrap_or_else(|| "your address".into());
    let parts = from_surface(&code_surface(&email, &brings), &at.tokens);
    let (id, next) = (mac.id.clone(), at.clone());
    let form = Form::present(parts, &at.window, Some("code"), &at.tokens, cx, move |form, action, cx| {
        let code: String = form.open.text("code").chars().filter(char::is_ascii_digit).collect();
        match action {
            "changed:code" => form.open.enable("apply", code.len() == 6),
            "cancel" => finish(&done, false, cx),
            "apply" if code.len() == 6 => {
                form.wait("apply");
                let (form, done, id, at) = (form.clone(), done.clone(), id.clone(), next.clone());
                let brings = brings.clone();
                super::run(cx, move |cloud| cloud.confirm_mac(&id, &code), move |answer, cx| {
                    match answer {
                        Ok(mac) => {
                            form.close();
                            super::refresh(cx);
                            match mac.state {
                                MacState::Approved => finish(&done, true, cx),
                                _ => wait_sheet(at, mac, brings, cx, done),
                            }
                        }
                        Err(error) => form.failed("apply", &super::why(&error)),
                    }
                });
            }
            _ => {}
        }
    });
    super::run(cx, move |cloud| cloud.send_mac_code(&mac.id), move |answer, _| {
        if let Err(error) = answer {
            form.failed("", &super::why(&error));
        }
    });
}
fn wait_sheet<F: FnOnce(bool, &mut App) + 'static>(at: At, mac: Mac, brings: Rc<str>, cx: &mut App, done: Once<F>) {
    let parts = from_surface(&wait_surface(&mac, &brings), &at.tokens);
    let next = at.clone();
    Form::present(parts, &at.window, None, &at.tokens, cx, move |form, action, cx| match action {
        "cancel" => finish(&done, false, cx),
        "email" => {
            form.close();
            code_sheet(next.clone(), mac.clone(), brings.clone(), cx, done.clone());
        }
        "apply" => {
            form.wait("apply");
            let (form, done, id) = (form.clone(), done.clone(), mac.id.clone());
            super::run(cx, |cloud| cloud.macs(), move |answer, cx| {
                let now = answer.map(|macs| macs.items.into_iter().find(|m| m.id == id));
                match now {
                    Ok(Some(mac)) if mac.state == MacState::Approved => {
                        form.close();
                        finish(&done, true, cx);
                    }
                    Ok(Some(_)) => form.failed("apply", "It isn’t approved yet."),
                    Ok(None) => form.failed("apply", here!("This Mac was refused.")),
                    Err(error) => form.failed("apply", &super::why(&error)),
                }
            });
        }
        _ => {}
    });
}
