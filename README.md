# lgjt mailer

Webbapp och API för att skicka mail till flera mottagare. Varje mottagare får
ett eget mail, så ingen ser de andras adresser. Utskicken köas och status visas
per mottagare. Gränssnittet använder [lgjt-ui](https://github.com/JohannesThoren/lgjt-ui).

## Kom igång

```sh
cp .env.example .env   # fyll i lösenord (minst 12 tecken) och SMTP
docker compose up -d --build
```

Öppna `http://<server>:8080`, logga in och skapa en API-nyckel under `/nycklar`.
Kör bakom en reverse proxy med https om den nås utanför det egna nätet, och sätt
då `COOKIE_SECURE=true`.

Utan Docker: `set -a; . ./.env; set +a; cargo run --release` (lyssnar på
`127.0.0.1:8080`). Citera då värden med mellanslag i `.env`.

## Avsändare

Utan `from` används `MAIL_FROM`. Vill du välja avsändare per utskick listar du
adresser eller hela domäner i `ALLOWED_FROM`, till exempel
`ALLOWED_FROM=@lgjt.xyz,larm@example.org`. SMTP-servern måste också tillåta
adressen, och domänen behöver SPF och DKIM för att mailen inte ska hamna i
skräpposten.

## API

Alla anrop kräver `Authorization: Bearer <nyckel>`.

```sh
curl -X POST http://localhost:8080/api/send \
  -H "Authorization: Bearer $LGJT_MAILER_KEY" \
  -H "Content-Type: application/json" \
  -d '{"to":["a@example.com","b@example.com"],"subject":"Backup klar","text":"Allt gick bra."}'
# 202 {"id":1,"recipients":2}

curl -H "Authorization: Bearer $LGJT_MAILER_KEY" http://localhost:8080/api/messages/1
```

| Fält      | Beskrivning                                 |
| --------- | ------------------------------------------- |
| `from`    | valfri avsändare, `Namn <adress>` går bra   |
| `to`      | 1–500 adresser, dubbletter tas bort         |
| `subject` | ämnesrad                                    |
| `text`    | ren text (`text` eller `html` måste finnas) |
| `html`    | valfri HTML-version                         |

Svaret `202` betyder att utskicket är köat, inte levererat. En nyckel ser bara
sina egna utskick. Fel: `400` ogiltiga fält, `401` ogiltig nyckel, `403`
otillåten avsändare, `404` okänt
utskick.

Status `sent` betyder att SMTP-servern tog emot mailet. Tillfälliga fel försöks
igen efter 1, 4 och 16 minuter. Om appen stoppas mitt i en sändning kan det
mailet skickas en gång till.

## Mallar

Skapa mallar under `/mallar`. Skriv `{{namn}}` i ämne, HTML eller text där ett
värde ska in. Du hittar på fälten själv, till exempel `{{server}}` eller
`{{antal filer}}`, och mailern frågar efter dem när du skickar. En ny mall börjar med en färdig HTML-grund, så ofta räcker det att
spara den och bara fylla i värdena när du skickar.

Mallen `lgjt` (logga, `{{rubrik}}` och `{{meddelande}}`) finns från start, liksom `lösenordskod` (`{{kod}}` och `{{giltighetstid}}`). HTML
som innehåller `cid:lgjt-logo`, till exempel `<img src="cid:lgjt-logo">`, får
loggan bifogad i mailet.

```sh
curl -X POST http://localhost:8080/api/send \
  -H "Authorization: Bearer $LGJT_MAILER_KEY" \
  -H "Content-Type: application/json" \
  -d '{"to":["a@example.com"],"template":"notis","vars":{"rubrik":"Backup klar","meddelande":"Allt gick bra."}}'
```

- Alla variabler i mallen måste ha ett värde, annars blir svaret `400`.
- Värden escapas i HTML, så de visas som text och kan inte innehålla egen HTML.
- `subject` kan anges för att ersätta mallens ämne. `text` och `html` går inte
  att kombinera med en mall.
- `GET /api/templates` listar mallarna och deras variabler. Alla nycklar kan
  använda alla mallar.
- Radbrytningar i ett värde syns i textversionen men inte i HTML, om inte mallen
  har `white-space:pre-line` på elementet.

## Utveckling

```sh
cargo test
```

## Licens

Copyright (c) 2026 Johannes Thorén. All rights reserved.

Licensed under the [LGJT License v1.1](LICENSE). Free for non-commercial use by
individuals, schools and non-profits. Anything else requires written permission: johannes@lgjt.xyz

`static/lgjt.css`, `core.css` och `utilities.css` är kopierade från lgjt-ui.
Rust-beroendena har sina egna licenser.
