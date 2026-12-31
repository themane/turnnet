# Hand tests in Chrome and Firefox (M37)

What automated tests cannot do: real phones, real network switches, a locked screen, a sleeping computer. You run these; a row counts only once you have run it. Plan and automated results: [Web_Implementation_Plan.md](Web_Implementation_Plan.md), M37.

**You need:** this computer, an Android phone with current Chrome and Firefox, and for part 4 the sample app and more devices.

## 1. Start a game

On this computer, from the repository root. The first number is all players, the second is how many of them are extra desktop players:

```bash
node bindings/web/hand-test/host.mjs 2 0
```

It prints a link for this computer, a link for any phone, and the invite alone. Send the phone link to your phone, for example by email to yourself. It holds the invite: whoever has it can join.

The game is a counter that goes up by one with each move. The page moves by itself, so a game of 600 moves runs for about 10 minutes at 2 players. Start a new game with the same command when it is over; `Ctrl+C` stops it.

**To read a result:** look for the newest `BACK IN PLAY … s after: …` line on the page. **Copy the log** copies everything, ready to paste to me.

**Pass** means: the counter goes up again within 10 s after you are back, you are still the same player number, and you did nothing but what the row says.

## 2. Android phone

Do every row in Chrome, then in Firefox. Unplug the phone from USB: a charging phone sleeps differently.

| # | Do this | Chrome | Firefox |
|---|---|---|---|
| 1 | On Wi-Fi, open the link. The counter runs within 30 s | not tested | not tested |
| 2 | On mobile data with Wi-Fi off, open a link to a new game | not tested | not tested |
| 3 | While playing, turn Wi-Fi off, so that the phone goes to mobile data | not tested | not tested |
| 4 | Turn Wi-Fi on again | not tested | not tested |
| 5 | Lock the screen for 1 minute, then unlock | not tested | not tested |
| 6 | Switch to another app for 1 minute, then come back | not tested | not tested |
| 7 | Reload the page | not tested | not tested |
| 8 | Airplane mode for 30 s, then off | not tested | not tested |
| 9 | Lock the screen for 5 minutes, then unlock. The page may say "Out of reach for too long"; then **Try again** must bring you back within 10 s | not tested | not tested |

## 3. Computer

Desktop Chrome and Firefox, on this computer or another one (phone link).

| # | Do this | Chrome | Firefox |
|---|---|---|---|
| 10 | Join, play, reload | automated: pass | automated: pass |
| 11 | Keep another tab in front for 7 minutes, then come back | automated: pass | not tested |
| 12 | Put the computer to sleep for 2 minutes, then wake it. Host on a **different** computer, or the host sleeps too. If the page says so, press **Try again** | not tested | not tested |

## 4. Mixed games

The Android app hosts. Connect that phone by USB for the first command only; it starts the installed sample app as host:

```bash
adb shell am start -n dev.turnnet.sample/.MainActivity --es tn_role host --ei tn_players 4 --el tn_moves 600 --es tn_relays n0 --el tn_move_delay 1000 --el tn_remove_after 600000 --el tn_timeout 7200000
```

Press **Copy invite** in the app and send it to this computer. This adds one desktop player and prints the links for the browsers:

```bash
node bindings/web/hand-test/host.mjs join PASTE_THE_INVITE 1
```

| # | Do this | Result |
|---|---|---|
| 13 | 4 players: the app, 1 desktop player, a Chrome and a Firefox page. The counter is the same everywhere | not tested |
| 14 | In that game, swipe the app away. The desktop player becomes host and the pages go on within about 60 s | not tested |
| 15 | The same with 8 players: `tn_players 8`, 3 desktop players, 4 pages | not tested |
| 16 | 8 players, app swiped away | not tested |

## 5. Battery and memory

| # | Do this | Result |
|---|---|---|
| 17 | Phone unplugged, screen on, play for 10 minutes. Battery percent before and after; the browser's memory in the phone's settings, if it shows it | not tested |

Data use is measured automatically; see the plan.
