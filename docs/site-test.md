# Site test before the plant gets the new build

Do parts A and B on spare PCs. Do part C at the plant only after A and B pass.
Write the result next to each line. Any "fail" stops the rollout.

Needed: one spare main PC (Windows), one spare player PC with a TV, a phone, a
printer, a speaker, and a copy of the plant's data folder
(`%APPDATA%\com.clarix.app`). The copy holds password hashes and plant data:
get permission to take it and delete it after testing.

## A. Install and upgrade

| # | Do | Expect | Result |
|---|---|---|---|
| A1 | Run the "Windows installer" workflow on GitHub and download the file | The workflow passes (it has never been run) | |
| A2 | Put the copied data folder on the spare main PC | | |
| A3 | Install. Windows warns because the file is unsigned | App starts, no black console window | |
| A4 | Sign in with an existing account | Old password works | |
| A5 | Open the data folder, `backups` | A `before-upgrade-...db` file is there | |
| A6 | Compare screens, gates, queue, users with the plant | Same | |
| A7 | Restart the PC | Data still there; app starts if auto-start was ticked | |

## B. Daily work

| # | Do | Expect | Result |
|---|---|---|---|
| B1 | Install on the player PC, pair it, approve it, choose a gate screen | Board shows that gate | |
| B2 | Add a truck with phone and transporter | On the TV within a few seconds; phone number not shown on TV | |
| B3 | Mark Loading in, then Loading out | TV updates each time | |
| B4 | With 3 trucks on one gate, try to load the third | Not allowed (default 2 at once) | |
| B5 | Pull the main PC's network cable for 1 minute | TV warns the list may be out of date | |
| B6 | Reconnect | Warning goes; list is correct | |
| B7 | Turn on voice on the speaker PC; mark a truck Loading in | Heard clearly at the gate | |
| B8 | Add and print pass on the real printer | Fits the paper; phone camera reads the QR | |
| B9 | Turn on phone access; sign in on a phone on plant-type Wi-Fi | Queue appears | |
| B10 | Phone and desktop change different trucks at about the same time | Both changes are kept | |
| B11 | Import a CSV with a few trucks | Correct count and gates | |
| B12 | Trucks > Report, export CSV, open in Excel | Times look right (Indian time) | |
| B13 | Settings > Back up now; follow the restore steps in the README | Restored data is complete | |
| B14 | Settings > Export support file | ZIP opens; no passwords or driver numbers in it | |
| B15 | Leave both PCs running for a full shift | No crash, no stuck TV | |

## C. At the plant

1. Record the baseline first: trucks per day and average gate-to-exit time.
2. Copy the data folder of the main PC somewhere safe.
3. Update the main PC **and every player PC** to the same build.
4. Check any script or other system that sends data to the main PC. The network
   write to `/api/trucks` was removed, and reading `/api/...` now needs a token.
5. Run B2, B3, B5 and B6 on the live system with one test truck.
6. Agree with the plant: phone access on or off, how long driver numbers are kept,
   which PC has the speaker.

## Going back

Close Clarix on every PC, reinstall the old build, and restore the data folder
copied in C2. Do not point an old build at the upgraded database: the old version
compares passwords as plain text, so converted accounts cannot sign in.
