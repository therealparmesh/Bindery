# Sending a book by email

In the book details, choose **Email to reader…**, then select the recipient. Rune reads the sender, recipients, aliases, default recipient, per-recipient format priorities, subject and SMTP relay from calibre's `smtp.py.json` in the platform configuration directory. Set `CALIBRE_CONFIG_DIRECTORY` to use a different directory. The first available preferred format is sent. EPUB and KEPUB attachments receive the current library metadata and cover in a temporary copy. Format conversions also use the current library metadata and cover. Other already-matching formats retain their original contents. Subject customization supports literal text and `{title}`.

Open **Library tools → Email settings…** to add or edit a reader, sender, format order and relay login. The recipient picker also opens settings on first use. Saving preserves other recipients, subjects, tags and unrelated settings. The password field keeps the existing login when left blank. For a manually provisioned installation, create `smtp.py.json` in the configuration directory. This example uses a local test relay and an EPUB reader. Replace the sender, recipient and relay with the settings for the intended account. The three values for each reader are its preferred formats, automatic delivery setting, and default recipient setting.

```json
{
  "from_": "books@example.test",
  "accounts": { "reader@example.test": ["EPUB,PDF", false, true] },
  "aliases": { "reader@example.test": "My reader" },
  "relay_host": "localhost",
  "relay_port": 587,
  "encryption": "TLS"
}
```

The standalone `calibre-smtp` command supports a subject, one attachment and one or more recipients, or a complete email on standard input. Run `calibre-smtp --help` for its switches. It accepts explicit relay settings independently of the desktop accounts. TLS is the default relay mode and requires STARTTLS. SSL uses implicit TLS. The client verifies certificates using the bundled Mozilla trust roots. Use `--cafile` for private relay CAs, including certificates installed only in an operating-system trust store. Without a relay, delivery resolves the recipient domain's MX records using the system DNS configuration and connects on port 25. A domain with no MX records uses the implicit host, and a null MX rejects delivery.

On failure, `--outbox DIR` writes a message atomically to `DIR/new` in Maildir format. Direct delivery saves only undelivered recipients for a manual retry. Filter mode derives the envelope from To, Cc and Bcc and removes the Bcc header from the wire message. Background submission is available with `--fork`.

Run `cargo test --locked --manifest-path rust/mail/Cargo.toml` for nine tests covering a real local MX reply, implicit and null MX, authenticated SMTP, MIME and attachment bytes, encrypted SMTP with an explicit test CA, a missing STARTTLS capability, Bcc handling, Maildir failure and account editing, saving, reopening and delivery. All DNS and SMTP traffic in these tests stays on loopback. Acceptance and delivery policies of real email and reader services depend on those services and the sender's account.

`check-recordings.sh` compares the native CLI with calibre 9.20 using the same loopback SMTP server. Three recorded cases check composed text, an RFC email supplied on stdin, and an EPUB attachment. The comparison includes envelope sender and recipients, subject, decoded message body, attachment filename, MIME type and bytes. Set `CALIBRE_BIN_DIR` to the reference installation, and optionally `RUST_ANYTHING` to the migration tool's executable.

The standalone Linux ARM64 desktop was also exercised through its rendered X11 interface in Debian 12.15. Starting with an empty configuration, the test entered a sender, reader and local relay in the form, saved the account, closed and reopened the recipient picker, and sent the selected book. The loopback relay received the EPUB with the current catalogue title. The source EPUB retained its original title.
