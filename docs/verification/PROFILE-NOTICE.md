# PROFILE NOTICE v1, GDPR reviewer brief and DPIA outline

Card P0 (PROF-NOTICE) of the profile design. Docs only. Sources: the profile design (sections 3.3
to 3.9, 4, 5, 7.4), the owner decisions for it, and `DATA-REQUESTS-POLICY.md` in this folder.

**Not a legal claim.** Nothing here says the feature meets a legal requirement. Legal judgements
are marked `for the GDPR reviewer` and posed as questions. Neutral terms are used on purpose.

## 1. NOTICE v1

Two texts in plain language with no legal terms; drafts that no member has seen. The blocks are
the exact constants that section 2 hashes. Retention (90 days) is the owner's confirmed value and
a setting: changing it changes the text, the version and the fingerprint. The contact line is a
placeholder; no mailbox, invite or address has been invented.

### 1.1 Start notice

Shown before the first answer. Buttons: `I understand, start my profile` and `I don't want to
take part`; nothing is stored until the first button is pressed, and the second stores nothing.

```notice-start-v1
Before you start your profile

To get access to this server, every member fills in a profile. A profile has a short about-me
part and a preference list: questions about what you like. The preference list comes in sizes;
the smallest is the mini list. Your answers are sensitive personal data, so please read this.

Finishing your profile, at least the mini list, and publishing it is a condition of access to
this server. The profile replaces the roles and the introduction channels, so a finished profile
is what the rest of the server is built on.

Who can see it: nobody sees anything before you publish. While you work, you have a draft, and
staff have no special access to drafts. After you publish, every age-verified member of this
server can see your profile, and only they can. Staff are members too, so they see it like any
other member.

Every question has an answer called "Prefer not to say". You can finish and publish the list
without sharing a single preference. "Prefer not to say" is never shown to anyone.

If you edit a published profile, nothing changes for other people until you press Publish again.
If you unpublish, your profile disappears from view, but you keep your access to this server.

The bot does not write your answers into any log, and nothing is shared outside this server. The
server runs on Discord, which carries the messages as it does for everything here. Nobody can
stop other members from taking a screenshot of what they can see.

You can see, export or delete your own data at any time with /profile: Preview, Export my data
and Delete my profile. If you have already left the server, ask at the contact below.

If you leave the server, your profile is hidden from everyone at once. It stays hidden for 90
days in case you come back, and then it is deleted. You can ask for it to be deleted sooner at
any time. After a deletion, the only thing kept is a short record that a deletion was requested
and carried out. It holds no answers and no profile text.

If you do not want to take part, you can choose not to join this server.
Notice version 1.
Questions, or to ask for deletion: [OWNER TO SUPPLY]
```

### 1.2 Publish notice

Shown before the Publish button, and again before every later `Publish changes`. Buttons:
`Publish`, `Preview first`, `Not now`.

```notice-publish-v1
Publish your profile?

After you press Publish, every age-verified member of this server, including staff, can see your
about-me part and every answer in your list except "Prefer not to say". "Prefer not to say" is
never shown.

Publishing your profile is a condition of access to this server. Later edits stay private: nothing
changes for other people until you press Publish again.

You can unpublish, edit or delete your profile at any time. Unpublishing does not remove your
access: you keep your access to this server.

The bot does not write your answers into any log, and nothing is shared outside this server.
Nobody can stop other members from taking a screenshot of what they can see.

If you leave the server, your profile is hidden from everyone at once. It stays hidden for 90
days in case you come back, and then it is deleted. You can ask for it to be deleted sooner at
any time.
Notice version 1.
Questions, or to ask for deletion: [OWNER TO SUPPLY]
```

## 2. FINGERPRINT RULE

**Rule.** The version number says which wording was meant; the fingerprint says which bytes were
on screen, so a wording change without a version bump shows up. When a member presses a button
that accepts a notice, the runtime takes the exact text it displayed, encodes it as UTF-8 and
hashes it with SHA-256 (the existing `ring::digest` helper or any plain SHA-256; no new
dependency). The stored value is the lowercase hex digest. The text is hashed exactly as shown:
no trimming, no re-wrapping, no normalisation, LF line ends, no trailing newline. The notices are
ASCII only, so no Unicode normalisation question arises. One record per acceptance stores the
notice id (`start` or `publish`), the version, the digest, the time and the member; it is deleted
with the profile.

**Test vectors.** One command, standard library only; it prints id and digest for each block above
(the block is the text between the fences, without the newline before the closing fence):

```text
python -B -c "import hashlib,re,sys;[print(k,hashlib.sha256(v.encode()).hexdigest())
for k,v in re.findall(r'\x60{3}notice-(\w+)-v1\n(.*?)\n\x60{3}',open(sys.argv[1],
encoding='utf-8',newline='').read().replace('\r\n','\n'),re.S)]" docs/verification/PROFILE-NOTICE.md
```

| Text | Version | SHA-256 of the exact bytes |
| --- | --- | --- |
| `start` | 1 | `a24e34da7f69612d77f605cfd3688a1089e601b68b650eeda9e02ccac85613b9` |
| `publish` | 1 | `087ebde1e46e812f6a318374e8536f6a8e3c930df8d489d02cd17d1d198fe602` |
| `empty text` | - | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` |
| `abc` | - | `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad` |
| `abc plus LF` | - | `edeaaff3f1774ad2888673770c6d64097e391bc362d7d6fb34982ddf0efd18cb` |

The reference rows are fixed strings, so any machine and any SHA-256 tool can check the method.
`abc` and `abc plus LF` differ, which is why the trailing-newline rule matters. Any edit to a
block changes its row; the table must then be recomputed with the one-line command.

## 3. ONE-PAGE BRIEF FOR A GDPR REVIEWER

Legal points below are questions; `for the GDPR reviewer` marks where your judgement is needed.
- **1. Feature.** An age-restricted community server on Discord (age-verified members). A bot
  lets each member build a profile: a short about-me part and a preference list, a fixed set of
  questions about personal likes, in four nested sizes (mini, classic, extended, ultimate). Each
  row has one of seven answers: Favourite, Love, Like, Curious, Fine with it, Not for me, Prefer
  not to say. The last is never shown or counted. Design stage only: nothing is live.
- **2. Data categories.** (a) Basics: fixed-choice fields (for example pronouns, an optional
  orientation choice) and at most two short free-text fields. (b) One answer per list row.
  (c) A notice record: notice, version, text fingerprint, time. (d) After a deletion only: that
  a deletion was requested and carried out (member id or one-way token, times, store names).
  No messages, files, names or avatars. `for the GDPR reviewer`: the list, and possibly some
  basics fields, are special category data (Art. 9(1)); the design treats them as such.
- **3. Condition of access.** Without the access role a member cannot reach the main channels.
  The role is granted once the member has published a profile with at least the mini list; this
  replaces role pickers and introduction channels. Unpublishing later keeps the role. Every row
  has the neutral answer, so completing the list never requires disclosing a preference. A
  member who does not want to take part can choose not to join. Staff see published profiles
  like any member, cannot see drafts or export anyone's data; nothing is logged.
- **4. Consent mechanics.** (a) Information: verification and the rules say a profile is
  required, who sees it and how to leave. (b) Start: a notice appears before the first answer;
  pressing `I understand, start my profile` creates the draft and records version and
  fingerprint; nothing is stored before that, and declining stores nothing. (c) Publish: a
  second notice with a preview; pressing Publish is the separate, explicit act agreeing to the
  disclosure, recorded the same way. Unpublish, edit and delete take one step, no staff, no
  reason. Edits stay in a draft until the member publishes again. If a notice changes later,
  existing profiles stay published (owner decision) and the version each member saw is kept.
- **5. Retention.** Drafts expire after 30 days without an edit while access is not yet granted.
  The published copy and notice record die with the profile. A member who leaves, is removed or
  is banned: profile hidden from everyone at once, kept hidden for 90 days (a setting) so a
  returning member need not start over, then deleted by a scheduled job; on request deleted at
  once. No legal hold applies. Whether a ban should shorten the 90 days is open. Backups
  (proposed, unencrypted today): a deletion leaves them when they rotate out; a restore replays
  an erasure journal of keyed hashes. Deletion record: kept until the oldest backup rotates out.
- **6. Open legal questions (from the design risk section; none settled).** (a) Special
  category data is prohibited unless an Art. 9(2) condition applies. (b) Art. 9(2)(a) needs
  explicit consent, but Art. 7(4) presumes consent is not freely given when access depends on
  processing not necessary for the service. Counter-argument: the list is the service, so it is
  necessary; whether a regulator accepts that is open. (c) Other bases look weak: made public
  by the member, not-for-profit body, household exemption; contract or legitimate interest
  cover only ordinary fields. (d) Objections to expect: conditionality, bundled consent, staff
  power imbalance, unclear notices, backups, screenshots, a US carrier, no DPIA. (e) Mitigations:
  neutral answer on every row (strongest), two notices, clean exit, notice record. None removes
  the Art. 7(4) problem.
- **7. Questions the owner wants answered, in order.**
  1. Is the preference list special category data, and which basics fields are too?
  2. Does a published profile as a condition of access defeat freely given explicit consent? If
     so, what lawful basis or design change would you advise?
  3. Is "the list is the service, so the processing is necessary" tenable, narrowly read?
  4. Does the neutral answer on every row (never shown) change your answer to question 2?
  5. Do the two notices and the separate Publish press give specific, informed consent?
  6. Is withdrawal as easy as giving consent: unpublish, edit, delete, with access kept?
  7. Is 90 days hidden after leaving defensible, and should a ban shorten or end it?
  8. What retention for the deletion record, and is a one-way token enough?
  9. Is the notice wording enough on disclosure, retention and rights? Is anything missing?
  10. Is a DPIA required before launch at this scale, and what must it contain?
  11. Must backups be encrypted before launch, and must a deletion reach backups?
  12. Is a member's screenshot of a published profile the server's responsibility?
- **Deliverable.** Written answers to 1 to 12, and whether both notices may be shown as drafted.

## 4. DPIA OUTLINE (headings with one-line notes only)

1. **Description of the processing.** The feature and its purpose in one readable paragraph.
2. **Scope.** The age-restricted server, the profile store, the preference list, the bot.
3. **Data flows.** Member writes answers; bot keeps a draft and a published copy; purge job runs.
4. **Data inventory.** Basics fields, list answers, neutral value, notice record, deletion record.
5. **Data subjects.** Every age-verified member who joins, rejoins or leaves.
6. **Purpose and lawful basis.** Purpose stated; the basis is left to the reviewer.
7. **Necessity and proportionality.** Condition of access and the notices weighed against it.
8. **Risks to members.** Conditionality, staff power imbalance, screenshots, Discord as carrier.
9. **Risks to the server.** A leaked draft, a failed purge job, backups holding deleted data.
10. **Controls in the design.** Neutral answer, two notices, no logging, publish step, retention.
11. **Controls still missing.** Encrypted backups, the reviewer's advice, any later web form.
12. **Consultation and residual risk.** Owner, reviewer, members: not yet done; stated by them.
13. **Sign-off.** Reviewer, date, notice version reviewed and its fingerprint row.

## 5. What changes when the rules are rewritten

The rules agreement is a bot button today and the rules will be rewritten, so the step will change.
Nothing in the notice texts names the rules step, so neither notice text changes with it.

- **Depends on the rules step:** (a) the information line the new rules must carry: a profile is
  required, who can see it, the neutral answer, how to leave and delete (information, not the
  acceptance of the profile); (b) the brief's item 4(a) and its order of steps; (c) DPIA items 3
  and 6, where the rules step is part of the data flow and the stated purpose.
- **Does not depend on it:** both notice texts, the fingerprint rule, the start and publish
  acceptance records, retention and the deletion record, and who can see a published profile.
- **Rule for the rewrite:** if the new rules change anything a member is told about the profile,
  bump the notice version (and so its fingerprint); if not, both stay. Show the reviewer the new
  rules with the notices.

## 6. Not done and not claimed

- No code, configuration or migration was written; no notice has been shown to a member; no legal
  conclusion is drawn and compliance is not claimed.
- Owner decisions followed: edits stay private until Publish; neutral answer never shown;
  Unpublish keeps access; 30-day draft expiry; staff see published profiles only; 90-day hold
  after leaving (a setting); erasure record kept after deletion; in-bot only for v1.
