# Sign in

A user adds an Organization by entering its server URL, their email address and their API key. Piluz then shows that Organization's Channels, people and the first Conversation.

## Sub-features

- `signin-form` (judge) shows the `Add an Organization` card on a start with no Accounts. Criterion: `signin-form.png` shows the card centred with all three fields and both buttons, nothing cut.
- `signin-api-key` (check `signin`) signs in with server URL, email and API key.
- `signin-loaded` (check `signin`) lists the Organization's Channels and people afterwards.

## How to get to it (user POV)

- Start Piluz with no Accounts. The sign-in card is the first screen.
- With an Account, open the Organization switcher (the button named after the Organization at the top of the sidebar) and choose to add an Organization. Not driven yet.
- Browser sign-in through `Check server`. Not drivable here: zmock offers no external sign-in methods.

## Driving it with piluzctl

Preconditions:

- `piluzctl up` just ran and nobody signed in.
- `piluzctl doctor` prints the zmock port as `zmock: Piluz Mock at port <port>`.

- **See the form.** Run `piluzctl wait --role dialog --label "Add an Organization"` and `piluzctl snap signin-form`. The card shows `Server URL`, `Email`, `API key`, `Check server` and `Sign in`.
- **Enter the server.** Run `piluzctl fill --role textbox --label "Server URL" "http://127.0.0.1:<port>"`. The field holds the URL and the `https://` prefix button disappears.
- **Enter the email.** Run `piluzctl fill --role textbox --label "Email" "alice@example.com"`.
- **Enter the API key.** Run `piluzctl fill --key input --within api-key "verifykey0123456789abcdef01234567"`. The field is secure, so its text cannot be read back.
- **Sign in.** Run `piluzctl tap --role button --label "Sign in"`, then `piluzctl wait --key org-name --text "Piluz Mock" --timeout 20` and `piluzctl wait --role textbox --label "Message" --timeout 20`. The Organization's name shows before its first Conversation does.
- **Proof.** Run `piluzctl snap signin-loaded` and `piluzctl tree signin-loaded`. The tree has `#general, 1 unread`, `welcome, 1 unread`, `Mock User (you), Online`, `Mock Friend, Offline` and the heading `#general › welcome`.

`piluzctl signin` runs the four fill and tap steps and the wait in one command, for recipes where sign-in is only a precondition.

## Gotchas

- The first click after launch can land before the window takes input. `piluzctl fill` retries until the field reports focus; a bare `tap` followed by `type` does not.
- The API key is fake and only zmock accepts it. The port changes on every `up`.
- `RUNE_CREDENTIALS=memory` keeps the key out of the OS keychain, so this recipe does not prove that the keychain write works.
- The log line `could not register piluz:// links` is expected for an unbundled debug binary.
