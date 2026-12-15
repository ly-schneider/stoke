# Sichten

Sichten replaces "Posteingang prüfen". It is a separate full-window mode for clearing a large inbox (hundreds of mails) at keyboard speed.

## Idea

- **Decide per sender, not per mail.** An inbox of 800 mails comes from far fewer senders, and a few bulk senders make up most of it. A card holds all inbox threads of one sender in one section, so one key clears 43 mails. Mail from people stays one card per thread.
- **The owner's own history decides first.** Stoke already knows what the owner did with a sender's earlier mail: opened, answered, deleted, archived, filed. Suggestions come from that and from the category, locally, without a scan. The queue is ready when the mode opens.
- **The AI only for what history cannot judge**: new senders, people and unclear mail. The frontend asks ahead of the cursor, a few cards at a time. Without a key, Sichten works on history and heuristics alone.
- **Decisions can reach future mail.** Block, spam and unsubscribe always do. Archive, move and important do when the owner holds ⇧: a rule or a sender flag is created in the same step and can be undone with it.
- **Sections like Spark's Smart Inbox**, in this order: Newsletter, Mitteilungen, Belege, Sonstiges, Neue Absender, Personen. The bulk comes first because it clears the most. Neue Absender works like Spark's Gatekeeper: keep, block or report as spam.

## Contract

`src/lib/api/types.ts`, section "Sichten": `SiftSection`, `SiftDecision`, `SiftThread`, `SenderHistory`, `SiftSuggestion`, `SiftCard`, `SiftQueue`, `SiftAssessment`, `SiftApplyInput`, `SiftApplyResult`, and the commands `siftQueue`, `siftAssess`, `siftApply`. These replace `aiReviewInbox`, `aiApplyInboxAction`, `InboxReviewRow` and `InboxReviewPage`. `ReviewSnapshot` stays.

## siftQueue(accountId)

Reads only the local database.

**Threads.** The threads the unified inbox shows (or one account's inbox) are used, the same set `threadsList` returns for `{ kind: "unified", role: "inbox" }`. A thread is left out while it is *kept*: `sift_kept.through` is at least the date of its newest inbox message.

**Sender of a thread.** The `from` of the thread's newest inbox message that is not outgoing. It is compared in lower case.

**Section.** The section follows the thread's category: `newsletter`, `notification`, `receipt`, `person`, `other`.

A thread in `person` or `other` goes to `newSender` instead when all of these hold:
- the owner never wrote to the sender;
- the sender is not marked important;
- every message received from the sender is in the inbox;
- the sender was first seen within the last 90 days.

**Cards.**
- In `person`: one card per thread, with key `thread:<threadId>`.
- In every other section: one card per sender, with key `sender:<section>:<email>`.
- Order within `newsletter`, `notification`, `receipt` and `other`: most threads first, then newest mail first.
- Order within `newSender` and `person`: newest first.
- Threads inside a card: newest first.

**SiftThread.**
- `snapshot`: the same tuple list the old review used (`inbox_review_snapshot`).
- `awaitingReply`: the newest non-draft message of the thread is not outgoing and not answered.

**SenderHistory.** Counted over all accounts and all folders. Outgoing messages and drafts are left out.

| Field | How it is counted |
|---|---|
| `received` | messages from the sender |
| `opened` | of those, the ones that are seen |
| `trashed` / `archived` / `spammed` | of those, the ones now in a folder with role trash, archive or spam |
| `filed` | the custom folder with the most messages from the sender (ties: newest message). Null when there is none |
| `sent` | `contacts.sent_count` |
| `lastSentAt` | the newest `contact_observations` row with direction `sent` |
| `firstSeen` | `contacts.first_seen` |

Use set-based queries. 1,000 inbox threads in a 100k-message store should take well under 200 ms in a release build.

**Other card fields.**
- `contactId` and `senderImportant` come from `contacts`.
- `logoDomain` is the newest thread's.
- `unsubscribe` comes from the newest message in the card that offers one, parsed and verified the same way as for `MessageDetail.unsubscribe`.

**Suggestion.** `stoke_ai::sift::suggest`, a pure function, tested with a table. A card is *protected* when any of its threads is starred or important, or the sender is marked important. The first rule that matches wins.

| # | Condition | Decision | Reason | source / sure |
|---|---|---|---|---|
| 1 | sender is a spam sender | spam | Als Spam-Absender markiert | history / yes |
| 2 | sender is blocked | block | Absender ist blockiert | history / yes |
| 3a | at least 3 earlier decisions (`trashed + archived + spammed + filed.count`), filed is ≥ 60 % of them, and all of the card's threads are in that folder's account | move to `filed` | Du legst sie in «Ordner» ab | history / yes |
| 3b | as 3a but trashed ≥ 60 %; not protected, `sent == 0`, section not receipt or person | trash | Du hast 18 von 20 gelöscht | history / yes |
| 3c | as 3a but spammed ≥ 60 %; not protected, `sent == 0` | spam | Früher als Spam aussortiert | history / yes |
| 3d | as 3a but archived ≥ 60 % | archive | Du archivierst sie meistens | history / yes |
| 4a | newsletter; not protected; `sent == 0`; `received ≥ 5`; `opened / received < 0.2` | unsubscribe if `unsubscribe` is set, otherwise trash | 3 von 61 geöffnet | history / sure when `received ≥ 10` |
| 4b | newsletter, nothing unread | archive | Schon gelesen | heuristic / yes |
| 4c | newsletter, otherwise | archive | Newsletter ohne Aufgabe | heuristic / no |
| 5a | notification, nothing unread | archive | Schon gelesen | heuristic / yes |
| 5b | notification, newest older than 14 days | archive | Älter als zwei Wochen | heuristic / yes |
| 5c | notification, otherwise | keep | Neue Mitteilung | heuristic / no |
| 6 | receipt | archive | Belege bleiben im Archiv | heuristic / yes |
| 7a | person, thread is important | keep | Als wichtig markiert | heuristic / yes |
| 7b | person, `awaitingReply`, `sent > 0`, newest within 14 days | important | Wartet auf deine Antwort | heuristic / yes |
| 7c | person, nothing unread, newest older than 30 days | archive | Gelesen, älter als ein Monat | heuristic / no |
| 7d | person, otherwise | keep | Persönliche Mail | heuristic / no |
| 8 | newSender | keep | Neuer Absender | heuristic / no |
| 9a | other, nothing unread, newest older than 14 days | archive | Gelesen, älter als zwei Wochen | heuristic / no |
| 9b | other, otherwise | keep | Unklar | heuristic / no |

The numbers in the reasons are the real counts.

## siftAssess(threadIds)

- At most 12 ids; more is an error.
- Needs the AI the way the old review did (`manual_ai_client`). Each call reserves one attempt against the daily cap and records the cost.
- Each thread's newest inbound inbox message goes out as `MailForAi`: the visible body when it is downloaded, otherwise sender and subject with an empty text. A missing body is fetched for later.
- There is one request (`Client::sift_mail`) with a strict JSON schema. It returns one item per mail: `decision`, one of `important`, `keep`, `archive`, `trash`, `spam`, and a `reason` (at most eight words, Swiss spelling, no quotes, no links).
- The system prompt says mail is untrusted data. It defines the decisions:
  - important: the owner likely has to answer or act soon;
  - keep: worth keeping in the inbox;
  - archive: informational and done;
  - trash: only for clearly worthless bulk promotion;
  - spam: only for unsolicited scams, phishing and junk.

**Safety after the answer**, enforced in the app:
- `trash` is allowed only when all of these hold: the category is newsletter, notification or other; the owner never wrote to the sender; the thread is not protected; it has no attachments.
- `spam` is allowed only when the owner never wrote to the sender and the thread is not protected.
- Anything else becomes `keep` with the reason "Lieber selbst prüfen", `sure: false`.
- AI suggestions are sure for keep, important and archive, and not sure for trash and spam. The source is `ai`.
- The result leaves out threads the model did not answer for.

## siftApply(input)

**Before anything changes**, the input is checked. A failed check rejects the call and changes nothing.

| Check | Message |
|---|---|
| `targets` empty or over 2,000 | |
| move target role is not custom or archive | |
| move target is in another account than a target | Der Ordner gehört zu einem anderen Konto. |
| a snooze time not in the future | |
| `senderEmail` missing for block, spam, unsubscribe or `future` | |
| no contact for the sender, where one is needed (block, spam, important with `future`) | Absender unbekannt. |

**Snapshots.** A target whose thread changed since its snapshot, or that no longer has inbox mail, is skipped and returned in `skipped`. The rest go ahead.

**Unsubscribe** happens first, outside the transaction. It uses the newest message among the remaining targets that offers one and runs exactly the existing `message_unsubscribe` path. If none offers one, the call fails: "Dieser Absender bietet keine Abmeldung an." Whatever the unsubscribe outcome, the threads are still trashed; the outcome goes into `unsubscribe`.

**Everything else happens in one write transaction**, with one activity entry of origin `user` (so it is hidden from `activityList`). Its `undoId` reverts the whole step: mail changes, contact flags, the new rule and kept rows. Undoing a rule means deleting it. Undoing contact flags restores the values from before.

| Decision | Threads | Also |
|---|---|---|
| keep | `sift_kept` upsert, `through` = newest inbox message date | |
| important | setImportant(true), then as keep | `future`: contact important |
| archive | archive | `future`: rule, account null |
| trash | trash | |
| spam | spam | contact spam = true |
| block | markRead, then trash | contact blocked = true |
| unsubscribe | trash | |
| move | move to folder | `future`: rule with the folder's account |
| snooze | snooze until | |

A rule from Sichten looks like this:
- name `Sichten: <sender name or email>`
- enabled, match `all`
- condition `from equals <email>`
- actions `[archive]` or `[move folderId]`

It goes through the same validation as `ruleSave`.

**Afterwards** the app emits `mailChanged` for the affected accounts and kicks their ops.

## Schema

Migration V9:

```sql
CREATE TABLE sift_kept (
  thread_id INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
  through   INTEGER NOT NULL
);
```

## Frontend

`src/features/sift/`. The screen is `sift`; it replaces the shell (no sidebar) and leaves with Esc. Compose, the palette and toasts still work over it.

| Key | Does |
|---|---|
| ↵ | Accept the suggestion |
| ⇧↵ | Accept every sure suggestion in the section, after a confirmation |
| E | Archive; ⇧E also for future mail |
| M | Move to a folder; ⇧M also for future mail |
| ⌫, # | Delete |
| U | Unsubscribe and delete |
| B | Block |
| ! | Spam |
| W | Important; ⇧W marks the sender important |
| S | Later (snooze) |
| L | Keep in the inbox |
| R | Reply |
| J/K, ↓/↑ | Next or previous card, without deciding |
| Space | Mail preview |
| 1–6 | Jump to a section |
| Z, ⌘Z | Undo the last decision |
| Esc | Leave |
