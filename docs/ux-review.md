# Setup, as someone who doesn't want to learn Swarm

Walked from the window a non-technical person actually sees: first run, a normal day, and the Mac that should need nothing after one visit. The list at the end is what to build later. This change doesn't rearrange those flows, except where Remember, updates, Help without asking, and the Mac permission rows had to appear.

## What an elderly Mac user still has to see

After the visit below, a normal day is: she logs in, Swarm is already open, and a call from the trusted contact is answered with nothing to press. An amber bar says he is connected. It turns red while he uses the computer. She does not have to read it. End, on that bar, hangs up if she wants him gone. Untick Help without asking, on his contact, and he has to ask again.

She still meets these, and only these, if setup was finished:

| What she might see | When | How to make it go away |
| --- | --- | --- |
| The unlock screen | The remembered passphrase was removed, or it no longer matches | Tick Remember once, on the visit. Forget is in Settings, not something she should press. |
| Lock when left | Someone turned it on | Leave it at never. Remember already ties Swarm to her login. |
| Screen Recording or Accessibility "not allowed yet" | macOS was never told, or it forgot after an update of the app bundle | Grant both once, in person. Open Settings on each row, turn Swarm on, Check again, quit and reopen if it still says not allowed. |
| A microphone or camera prompt from macOS | The first call that uses them | Place one short call during the visit, so the prompt happens then. |
| The amber or red bar | A trusted contact is connected, or using the computer | This is the indicator, not a question. She can ignore it. End is there if she wants the call over. |
| Windows-style consent, on a brother's PC | The installer is in Program Files | Install once with `/CURRENTUSER`, and later updates don't ask. A Program Files install can show one Yes prompt. |

She does not see an "update available" dialog. A newer release is downloaded, checked, and installed the next time Swarm starts or quits. If GitHub can't be reached, Swarm stays as it is.

### The one visit

1. Log in as her. Drag Swarm.app to Applications, so the copy is hers and a later update can replace it without a password.
2. Open Swarm. New user, or Add this device. Tick Remember on this computer and Start Swarm when I log in before accepting the passphrase. Write the 12 words down yourself; that screen is once.
3. Add yourself as a contact. On your row, tick Help without asking.
4. Settings: Screen Recording, Open Settings, turn Swarm on. Accessibility, the same. Check again. Quit and reopen if either still says not allowed.
5. Call her from your Swarm and ask to see the screen, so any microphone prompt happens while you're there.
6. Leave Lock when left at never. Leave Updates ticked.

## First run (Windows, the same shape on a Mac)

The window asks one question, then a form.

1. "Is this your first device with Swarm, or are you already on Swarm on another?" Two buttons: New user, Add this device to my user. The sentence under them is accurate and too long to read aloud.
2. New user: a name, a passphrase, the same again, Suggest a passphrase, Create identity. The passphrase rules are a paragraph. A weak one is refused in red, which is right, and the reason is zxcvbn's, which is not always plain.
3. Then 12 recovery words, once, and I've written them down. Copy the words is easy to press by mistake. There is no "someone else has written these down for me".
4. Add this device: a code to paste, or Scan a QR code, a device name, a passphrase twice, or 12 words via Bring it back. The code and the words are on one screen. A person who has neither in their hand is stuck, and the screen doesn't say to go and get them.
5. Remember and Start at login are two ticks under the passphrase. They are off. That's correct for a shared PC, and it's the thing the visitor has to remember to tick.

## A normal day

- Unlock, if Remember isn't ticked. One field, Unlock. Forgotten it is on the same screen as the words and a new passphrase, which is a lot of boxes for "I don't remember".
- Contacts on the left, under YOU, CONTACTS, GROUPS. Headings collapse. A request sits at the top of the contacts until it's answered.
- A contact's page is a long form: key, status, bandwidth, cover, their calls, help without asking, auto allow control, auto save files, message lifetime, then Chat, Audio Call, Video Call, Send File, Remove. Below that, the address, with Edit, and lists of addresses. The things a person does every day (Chat, Call) sit under settings they will never change.
- Add a contact is a form: code, or name, address, key, cover. Discover locally lists people on the same network. Both sides still have to add each other before either shows as online, and nothing in the form says the other person has a step too.
- Setting a contact's address is Edit, a field, Set address. A pasted `swarm:` code fills it. The field's help is one long sentence.
- A request: Add them, Dismiss, Block. Add them asks for a name. That's the right shape. The request can sit there with no sound if notifications are off.
- Relays, receive only, max sending, max receiving, and a device's address are on each device under YOU. The relay paragraph in the manual is the longest thing in the program. The checkbox itself is one line, which is fine; the consequence (a phone on mobile goes through the home PC) is not said on the row.
- Screen sharing is a button in a call. Remote control is another, and the other person must Allow, unless Help without asking or Auto allow control is already ticked. On a Mac, the two privacy rows are the one-time gate. On Wayland the desktop still asks which screen, the first time.

## What to simplify, in the order I'd build them

Each line is one change. Effort is how much of the window and the shared app layer moves, not calendar time.

1. **A "help this computer" card on first run.** One screen after the passphrase: the trusted person's code, the Remember and Start at login ticks already filled in, and the two Mac permission buttons. Effort: a new first-run step and saving the contact with Help without asking. Small, and it's the visit above as a screen instead of a checklist.
2. **Put Chat and Call above the settings on a contact.** The key, bandwidth, cover, lifetime and addresses drop under a "More" disclosure. Effort: layout only, in the contact details. Small.
3. **Say, on Add a contact, that they must add you too.** One sentence under Save, and the new contact shown as "waiting for them" until they do, which the row already knows. Effort: small.
4. **One address field that accepts a code, an IP or a name, with no Edit step.** The current Edit / Set address pair is two presses for a paste. Effort: small.
5. **Plain passphrase errors.** Replace the zxcvbn sentence with "That's too easy to guess. Use four or five words that don't go together." Keep the check. Effort: tiny.
6. **Recovery words as a step someone else can confirm.** "I've written them down" stays, and a second button "Someone with me has written them down" does the same thing, so it isn't only her job. Effort: tiny.
7. **A request makes a sound even when message sounds are off.** The first request from a person is the one moment that needs a person. Effort: small, in the notifier.
8. **Name the relay in the words on the device row.** "Other devices can reach your contacts through this one" instead of only "Relays for others", and leave the long explanation in Help. Effort: tiny.
9. **Hide cover, bandwidth and message lifetime until More.** They are real settings and they dominate the contact page. Effort: small, same disclosure as item 2.
10. **Windows: offer "install just for me" on first run of the setup.** `/CURRENTUSER` already exists. A single choice on the installer's first page, defaulting to just for me, stops the later consent prompt. Effort: the installer script only. Small.
11. **After Help without asking is ticked, the next call shares the screen without him pressing Control.** Today he still presses Control on his side; she doesn't see a prompt. Skipping his press means her screen is up as soon as the call connects. Effort: medium, in the call, and it should be obviously the same tick, not a new one.
12. **The floating bar's End, as a large control, and nothing else on it until he is actually controlling.** The amber bar is already non-blocking. A larger End, and no other words, is easier to hit if she wants him gone. Effort: tiny, in the bar.
