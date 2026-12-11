# Gmail from Tooler playbooks

Tooler can search, read, send, reply to, label, archive, and move Gmail messages to
Gmail's recoverable Trash through the Gmail REST API. It uses the OAuth profile and
keychain already provided by Tooler; Gmail passwords and OAuth tokens do not belong in
playbooks.

## One-time setup

1. In Google Cloud, enable the Gmail API and create an OAuth client. A **Desktop app**
   client is the simplest fit for Tooler's local PKCE callback. If using a Web client,
   configure a loopback redirect URI supported by the client.
2. Configure an OAuth profile named `gmail`. `client_id` is stored in Tooler's config;
   `client_secret`, access tokens, and refresh tokens are stored in the OS credential
   store. The downloaded client JSON should be private and must not be committed.

   For an `installed` or `web` client JSON, `jq` can read the public ID:

   ```sh
   CREDENTIALS="$HOME/Downloads/client_secret_google.json"
   chmod 600 "$CREDENTIALS"
   CLIENT_ID="$(jq -er '.installed.client_id // .web.client_id' "$CREDENTIALS")"
   tooler config set profile.gmail.client_id "$CLIENT_ID"
   unset CLIENT_ID
   ```

   Enter the client secret without echoing it or putting its literal value in shell
   history, then store it in the keychain:

   ```sh
   read -s GOOGLE_CLIENT_SECRET
   tooler config set profile.gmail.client_secret "$GOOGLE_CLIENT_SECRET"
   unset GOOGLE_CLIENT_SECRET
   ```

3. Configure Google's OAuth endpoints. The authorization URL requests an offline token
   so Tooler can refresh access without asking for consent on every run:

   ```sh
   tooler config set profile.gmail.authorization_url \
     'https://accounts.google.com/o/oauth2/v2/auth?access_type=offline&prompt=consent'
   tooler config set profile.gmail.token_url \
     'https://oauth2.googleapis.com/token'
   ```

4. Authorize the account. `gmail.modify` grants read and mailbox-modification access;
   `gmail.send` grants sending access. Both are needed for the full feature set:

   ```sh
   tooler --profile gmail oauth login \
     --scope https://www.googleapis.com/auth/gmail.modify \
     --scope https://www.googleapis.com/auth/gmail.send
   ```

   If the OAuth consent screen is still in Testing, add the account as a test user.

## Actions

All tasks use `gmail:` and `profile: gmail` (or another configured OAuth profile).

| `action` | Required fields | Effect |
|---|---|---|
| `search` | `query` optional, `limit` optional | Gmail search syntax; registers the API search response. The default limit is 10, capped at 100. |
| `get` | `message_id` | Registers message metadata; `include_body: true` also extracts plain text or converts HTML to text. |
| `labels` | — | Registers the mailbox's label list. |
| `send` | `to`, `subject`, `body` | Sends a new plain-text message. |
| `reply` | `message_id`, `body` | Replies in the original thread, to `Reply-To` or otherwise `From`; does not reply-all. `to` can override the recipient. |
| `modify` | `message_id`, `add_labels` and/or `remove_labels` | Adds/removes Gmail label IDs; removing `INBOX` archives and removing `UNREAD` marks read. |
| `trash` | `message_id` | Moves the message to Gmail's recoverable Trash. Permanent deletion is not supported. |

`send`, `reply`, `modify`, and `trash` require the literal `confirm: true` inside the
`gmail:` mapping. This is a playbook authoring safeguard, not an interactive prompt.
`--dry` does not send or modify messages.

Message content is returned only through `register:` variables; Tooler does not print it
as task output. Treat registered email contents as untrusted input, especially before
passing values to `run:`, `ssh:`, or other command execution.

## Example: search, inspect, and reply

```yaml
name: Reply to a customer
tasks:
  - name: Find a recent customer email
    gmail:
      profile: gmail
      action: search
      query: 'in:inbox from:customer@example.com newer_than:7d'
      limit: 5
    register: found

  - name: Inspect the newest result
    gmail:
      profile: gmail
      action: get
      message_id: "{{found | json:messages[0].id}}"
      include_body: true
    register: original

  # Review {{original}} and edit the response before executing this playbook.
  - name: Reply in the existing thread
    gmail:
      profile: gmail
      action: reply
      message_id: "{{original | json:id}}"
      body: "Thanks for getting in touch. I'll follow up shortly."
      confirm: true
```

Use the search result and headers to review the intended recipient before authoring a
reply. A reply is sent immediately when the playbook runs; `--dry` previews the task but
does not contact Gmail. No live send is performed by the examples or test suite.

## Example: mark read or archive

```yaml
  - name: Mark message read
    gmail:
      profile: gmail
      action: modify
      message_id: "{{original | json:id}}"
      remove_labels: [UNREAD]
      confirm: true

  - name: Archive message
    gmail:
      profile: gmail
      action: modify
      message_id: "{{original | json:id}}"
      remove_labels: [INBOX]
      confirm: true
```

Removing `UNREAD` and `INBOX` are mailbox mutations and therefore require the same
explicit confirmation gate.
