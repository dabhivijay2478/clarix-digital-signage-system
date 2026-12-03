# Clarix -> YardOS: features and YC readiness (3 Dec 2026)

Sources: "Profitable SaaS Ideas.pdf" (a Gemini chat, 49 pages), this repository, YC's apply page, a few web searches.
**Not included:** the Claude share link plan. It requires sign-in and could not be read.

## 0. First customer: AM/NS India, one plant

Reported by the founder; not checked against any tender document.

| Item | Amount |
|---|---|
| Project tender | Rs 6 lakh |
| Hardware (PCs, TVs etc.) | Rs 5 lakh |

**To confirm:** is the hardware extra (Rs 11 lakh total) or inside the Rs 6 lakh (about Rs 1 lakh left for software and services)? Also: is it installed and in daily use, which plant, which modules, how much is invoiced and paid, and GST included or not.

What this changes:
- You have a buyer and a price point. Customer discovery starts here, not from zero.
- The P0 fixes in section 3 are now urgent, because they would be on a customer's network. Fix them and plan a patch visit.
- Hardware is pass-through money. Report it separately from software revenue.
- A one-time project is not recurring revenue. Offer an annual maintenance contract (support, updates, backup checks); for example 15-20% of the software value, to be tested with the buyer.

Check the contract for:
- Which company signed it, and who owns the source code and any customisation
- Warranty period, response times, penalties
- Whether you may name AM/NS India or use its logo (get this in writing before a website, deck or YC application mentions it)
- Whether site data, photos or screenshots may leave the plant

Do this at the plant:
1. Record the baseline now: trucks per day, average gate-to-exit time, longest waits
2. Record the same after 30 and 90 days
3. Name one daily user and one decision maker; visit weekly and write down every complaint
4. Ask for a reference letter or completion certificate

### Expansion inside AM/NS

Public sources list other sites: Hazira (Gujarat), Pune and Khopoli (Maharashtra), Gandhidham (Gujarat), Paradip (Odisha), Vizag (Andhra Pradesh), Kirandul (Chhattisgarh), and service centres. Whether any of them has a truck queue problem is unknown; ask your plant contact for an introduction. New vendors register at https://sourcing.amns.in/VRP/VendorRegistration (check you are registered correctly).

Do not rely on one customer: in parallel, approach other steel, cement and heavy manufacturing plants.

## 1. Recommendation

Do not build "an OS for all industries". Sell one thing to one buyer first:

> For factories and warehouses with truck queues: gate entry, truck token on a TV with voice call, and a turnaround-time report. Works without internet.

Clarix already has the middle of this. Video proof is the second product to add, after a customer asks to pay for it.

Keep Rust. The PDF suggests Go + React Native; rewriting would cost weeks and give the customer nothing.

## 2. What exists today

- Truck token board: waiting / loading / in / out, 2 gates, alerts, CSV/Excel import
- Dispatch counts (today, 24h, month) and average loading time
- TV players with pairing, offline sync, Samsung Tizen receiver, browser player
- Signage: content, playlists, schedules, marquee, production dashboards
- Users, roles, SQLite storage, CI on Windows, macOS and Linux

Not found in the code: gate pass, voice announcement, driver messages, camera, barcode, weighbridge, licensing, auto-update, mobile app.

## 3. Fix before any customer installs it (P0)

| # | Problem found | Fix |
|---|---|---|
| 1 | `/api/proxy` fetches any URL with no login and permissive CORS (`src/lan/server.rs`) | **Done in code (3 Dec 2026):** `/api/proxy` removed |
| 2 | Screens, content, trucks, production data and media can be read by anyone on the LAN | **Done in code:** data, media and event endpoints need an approved device token |
| 3 | `.env` values, including `ADMIN_PASSWORD`, are compiled into the binary (`build.rs`) | **Done in code:** nothing compiled in; first-run "create admin" screen |
| 4 | Passwords use one round of SHA-256 and plain text is still accepted (`src/backend/auth.rs`) | **Done in code:** Argon2id; old hashes upgrade at login; no plain-text login |
| 5 | Gate capacity is fixed at 2 (`src/ui/trucks.rs`) | **Done in code:** set per gate, default 2 |
| 6 | No signed installer or updater | **Partly:** installer script, auto-start option and a copy before database changes. Still needs a code-signing certificate, a test on Windows and an updater |
| 7 | No backup of the database found beyond content ZIP (verify) | **Done in code (Phase 1):** daily automatic backup, 14 kept; restore steps in README, not yet rehearsed on a plant PC |
| 8 | Few tests | Truck rules, sync, phone page, report, backup and upgrade now have tests; no test on real hardware |
| 9 | The `/player` page (browser and Samsung receiver) is missing from the native Rust app | **Partly:** a truck board only; signage content still needs a packaged player |
| 10 | Paired players did not receive truck data or calls from the controller | **Done in code:** queue, gate settings and call alerts reach packaged players; automated test only, not yet on two machines |
| 11 | A paired player could not move to a reinstalled main PC: it kept the old token and revision | **Done in code:** an approved new pairing replaces both; automated test only |

Items 1-4, 10 and 11 are changed in the source only. An installed copy stays exposed until you build, install and verify it on site. Change any password that was in a `.env` used for an earlier build.

## 4. Features, in build order

Anything promised in the AM/NS tender comes first, whatever its place below. If the plant uses a weighbridge or SAP and asks for it, move that item up from P3.

### Build phases

| Phase | Contents | Status |
|---|---|---|
| 1 | Daily database backup; turnaround report with CSV (item 4); record of who changed each truck (item 7); "today" and "this month" counts follow the PC's clock instead of UTC | Built; automated tests |
| 2 | Gate entry details: driver phone, transporter, purpose (item 1); long-wait alert (item 5); support log export (item 8) | Built; automated tests |
| 3 | Gate pass with QR (item 2); voice announcement (item 3; needs Hindi, Gujarati and English recordings) | Built; automated tests. Not yet printed or heard at a gate; recordings not yet made |
| 4 | Phone web page for guard and dock supervisor (item 6) | Built; automated tests and a local browser check. Not yet used from a real phone. No HTTPS |
| 5 | Configurable trucks per gate; Windows installer script; database copy before upgrades; `/player` truck board; more tests | Built; automated tests and a local browser check. Installer never run; no code signing or auto-update; board not tried on a TV |
| 6 | Gaps found while building: paired screens could overwrite the queue; gate screens set up only through gate assignment showed an empty board; no out-of-date warning on TVs; import ignored entry details; no way to delete driver phone numbers | Built; automated tests. Warning not yet seen on a real TV |
| Next | Site test on real PCs, TVs, printer and speaker before more features | |
| Later | P2: driver self-check-in and dock slots (drivers need network access: ask the plant), licence file (decide terms), WhatsApp and remote view (outside accounts). P3 when a customer pays | |

Driver phone numbers are personal data: agree with the plant why they are collected and how long they are kept. Deletion after a set number of days is available but off by default.

The turnaround report starts a truck's clock when it is added to the queue, not when it reaches the plant gate. Phase 1 does not record gate arrival separately.

### P1: make one plant work well (about 4-6 weeks, estimate)
1. Gate entry form: truck number, driver phone, transporter, purpose, time
2. Printed token / gate pass with QR
3. Voice announcement on the TV in Hindi, Gujarati, English (recorded clips work offline)
4. Turnaround report: gate -> dock -> exit, per truck, gate, transporter; daily PDF/Excel
5. Long-wait alert (configurable minutes)
6. Phone web page for the guard and dock supervisor (served by the controller, no app store)
7. Audit log: who changed which status
8. One-click support log export

### P2: first paying customers
9. WhatsApp "your truck is called" to the driver (needs internet)
10. Driver self-check-in by QR
11. Dock appointment slots
12. Offline licence file (signed, per site, grace period)
13. Owner's remote view (opt-in cloud summary)
14. Tally / Excel export

### P3: only when a customer pays for it
15. Barcode-triggered loading video with search by invoice number
16. Weighbridge serial capture
17. Number-plate OCR
18. Multi-site head office dashboard
19. SAP / Oracle / Salesforce connectors
20. Native mobile apps, LG webOS, Android TV

## 5. Claims in the PDF to treat with care

- **"No real competition"**: not true. Vendors include LoadProof (loading photo/video proof), Vikbot DockBot, Unicommerce UniCapture (packing video, India), and in India yard/gate tools from Fretron, Ingenx, QodeNext, Wipro and NEC. These are from search listings, not hands-on checks.
- **Pricing is inconsistent**: the PDF gives Rs 4,999-9,999 per month in one place and Rs 8,000 per year in another. The AM/NS tender (section 0) is far above Rs 8,000, so do not use that price for large plants. Starting point to test: a one-time implementation fee, hardware billed separately, and an annual maintenance or subscription fee. One tender does not prove the market price.
- **72-hour lock if offline**: conflicts with the offline-first promise and could stop a factory's gate. Use a long grace period and never block live operations.
- **Hardware IDs are not immutable**: PCs get repaired. Provide a re-activation route.
- **MCP "zero-code" ERP sync**: do not let a model guess field mappings while writing to SAP. Map once, have a person approve, then run fixed code.
- **Driver licence / Aadhaar scanning and dock video** are personal data. Collect the minimum and get legal advice (DPDP, GDPR).
- TrustMRR revenue figures in the PDF were not verified.

## 6. Getting more real users

1. Week 1-2: stabilise AM/NS (P0 fixes, baseline numbers).
2. Week 1-4: visit 20 other plants with truck queues. Ask: trucks per day, average wait, last detention charge or short-shipment dispute, who pays, what they use now. Do not demo first.
3. Week 5-8: win 2 more paid pilots. Agree one number in advance, such as average turnaround time.
4. Month 3: publish a before/after case study (with permission), sign maintenance contracts, ask for two referrals.

Weekly numbers to track: sites live, trucks processed, days used per week, paying sites, monthly revenue, average turnaround time.

## 7. YC readiness

Dates: Winter 2027 on-time deadline was 2 Nov 2026 at 8pm PT. Late applications are still accepted with no promised reply date. The batch is January to March, in person in San Francisco. Later batches can be applied to now through Early Decision. Source: https://www.ycombinator.com/apply

Checklist:
- [ ] **Confirm who owns the code.** The README says "Internal MG Enterprise tooling, all rights reserved". If an employer or client owns it, get a written assignment before selling or applying.
- [ ] Co-founder, or a clear reason to go solo (one who sells to industry helps)
- [ ] AM/NS plant using it every week, with before/after numbers
- [ ] Revenue stated honestly: software, hardware and recurring shown separately
- [ ] Written permission to name AM/NS India (otherwise say "a large steel plant", if the contract allows)
- [ ] 2 more paying sites outside this plant
- [ ] One-sentence description, 1-minute founder video, 2-3 minute product demo
- [ ] Numbers: users, revenue, growth, with dates
- [ ] Why now, why you, who the competitors are, how it gets big (yard software is the entry; say what comes after)
- [ ] Landing page with a booking link
- [ ] Company incorporation (YC will explain accepted structures)

Suggested one-liner: "Offline-first software that cuts truck waiting time at factory gates."
