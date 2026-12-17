"""A local stand-in for Discord's REST API and gateway. Voice is the listener's part.

Serenya is pointed here by SERENYA_MEASURE_DISCORD. Other bots find it under
Discord's own names, inside an isolated network, with FAKE_TLS.

Control (HTTP on the REST port):
  POST /_ctl/play?guild=N&query=URL             a /play interaction
  POST /_ctl/command?guild=N&name=stop&opts=[]  any other slash command
  POST /_ctl/message?guild=N&text=!play         a message typed by a listener
  GET  /_ctl/answer?id=N                        when a command was sent and answered
  GET  /_ctl/said?id=N&guild=N                  the same for a typed message
  GET  /_ctl/events                             everything that was recorded
"""

import asyncio
import json
import os
import time
from urllib.parse import urlparse, parse_qs

import websockets

HOST = os.environ.get("FAKE_HOST", "127.0.0.1")  # what is told to the bot
REST_PORT = int(os.environ.get("FAKE_REST_PORT", 8090))
GW_PORT = REST_PORT + 1
GUILDS = int(os.environ.get("FAKE_GUILDS", 4))

BOT_ID = 1000
APP_ID = 1000
USER_ID = 5000
TS = "2026-01-01T00:00:00.000000+00:00"
ALL_PERMS = str((1 << 50) - 1)

# FAKE_TLS=server.pem: also answer as discord.com and gateway.discord.gg, port 443,
# for bots that cannot be pointed elsewhere and only get other names and a test CA.
TLS = os.environ.get("FAKE_TLS")
GATEWAY = "wss://gateway.discord.gg" if TLS else f"ws://{HOST}:{GW_PORT}"

events = []  # (monotonic seconds, kind, detail)
gateway_sockets = []
interaction_id = 9_000_000


def bot_id_of(token):
    """fakeN tokens map to bot user N, so that accounts stay distinct."""
    token = (token or "").removeprefix("Bot ").strip()
    digits = "".join(ch for ch in token if ch.isdigit())
    return 1000 + int(digits or 0)


def record(kind, **detail):
    events.append({"t": time.monotonic(), "ns": time.time_ns(), "kind": kind, **detail})


def user(uid, name, bot=False):
    return {
        "id": str(uid),
        "username": name,
        "discriminator": "0",
        "global_name": name,
        "avatar": None,
        "bot": bot,
        "system": False,
        "public_flags": 0,
        "flags": 0,
    }


def guild_id(i):
    return 2000 + i


def role(gid):
    return {
        "id": str(gid),
        "name": "@everyone",
        "color": 0,
        "hoist": False,
        "icon": None,
        "unicode_emoji": None,
        "position": 0,
        "permissions": ALL_PERMS,
        "managed": False,
        "mentionable": False,
        "flags": 0,
        "colors": {"primary_color": 0, "secondary_color": None, "tertiary_color": None},
    }


def channel(cid, gid, kind, name):
    c = {
        "id": str(cid),
        "guild_id": str(gid),
        "type": kind,
        "name": name,
        "position": 0,
        "permission_overwrites": [],
        "nsfw": False,
        "parent_id": None,
        "flags": 0,
    }
    if kind == 2:
        c.update({"bitrate": 128000, "user_limit": 0, "rtc_region": None})
    else:
        c.update({"topic": None, "last_message_id": None, "rate_limit_per_user": 0})
    return c


def member(gid, u):
    return {
        "user": u,
        "nick": None,
        "avatar": None,
        "roles": [],
        "joined_at": TS,
        "premium_since": None,
        "deaf": False,
        "mute": False,
        "flags": 0,
        "pending": False,
        "permissions": ALL_PERMS,
        "guild_id": str(gid),
    }


def voice_state(gid, cid, uid, session="s"):
    return {
        "guild_id": str(gid),
        "channel_id": str(cid) if cid else None,
        "user_id": str(uid),
        "session_id": session,
        "deaf": False,
        "mute": False,
        "self_deaf": False,
        "self_mute": False,
        "self_video": False,
        "suppress": False,
        "request_to_speak_timestamp": None,
    }


def guild(i, bot_id):
    gid = guild_id(i)
    human = user(USER_ID + i, "listener")
    bot = user(bot_id, "serenya", bot=True)
    return {
        "id": str(gid),
        "name": f"guild-{i}",
        "icon": None,
        "icon_hash": None,
        "splash": None,
        "discovery_splash": None,
        "owner_id": str(USER_ID),
        "afk_channel_id": None,
        "afk_timeout": 300,
        "widget_enabled": False,
        "widget_channel_id": None,
        "verification_level": 0,
        "default_message_notifications": 0,
        "explicit_content_filter": 0,
        "roles": [role(gid)],
        "emojis": [],
        "features": [],
        "mfa_level": 0,
        "application_id": None,
        "system_channel_id": None,
        "system_channel_flags": 0,
        "rules_channel_id": None,
        "max_presences": None,
        "max_members": 500000,
        "vanity_url_code": None,
        "description": None,
        "banner": None,
        "premium_tier": 0,
        "premium_subscription_count": 0,
        "preferred_locale": "en-US",
        "public_updates_channel_id": None,
        "max_video_channel_users": 25,
        "max_stage_video_channel_users": 50,
        "nsfw_level": 0,
        "stickers": [],
        "premium_progress_bar_enabled": False,
        "safety_alerts_channel_id": None,
        "joined_at": TS,
        "large": False,
        "unavailable": False,
        "member_count": 2,
        "voice_states": [voice_state(gid, 3000 + i, USER_ID + i)],
        "members": [member(gid, human), member(gid, bot)],
        "channels": [channel(3000 + i, gid, 2, "voice"), channel(4000 + i, gid, 0, "text")],
        "threads": [],
        "presences": [],
        "stage_instances": [],
        "guild_scheduled_events": [],
    }


def message(cid, content="ok"):
    return {
        "id": str(int(time.time() * 1000)),
        "channel_id": str(cid),
        "author": user(BOT_ID, "serenya", bot=True),
        "content": content,
        "timestamp": TS,
        "edited_timestamp": None,
        "tts": False,
        "mention_everyone": False,
        "mentions": [],
        "mention_roles": [],
        "attachments": [],
        "embeds": [],
        "pinned": False,
        "type": 0,
        "flags": 0,
        "components": [],
    }


# ---------------------------------------------------------------- REST


async def rest(reader, writer):
    try:
        while True:
            head = await reader.readuntil(b"\r\n\r\n")
            lines = head.decode("latin-1").split("\r\n")
            method, target, _ = lines[0].split(" ", 2)
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    k, v = line.split(":", 1)
                    headers[k.strip().lower()] = v.strip()
            body = b""
            if "content-length" in headers:
                body = await reader.readexactly(int(headers["content-length"]))
            status, payload = await route(method, target, body, bot_id_of(headers.get("authorization")))
            data = b"" if payload is None else json.dumps(payload).encode()
            writer.write(
                (
                    f"HTTP/1.1 {status} X\r\n"
                    + ("Content-Type: application/json\r\n" if data else "")
                    + f"Content-Length: {len(data)}\r\n\r\n"
                ).encode()
                + data
            )
            await writer.drain()
    except (asyncio.IncompleteReadError, ConnectionError):
        pass
    finally:
        writer.close()


def parsed(body, default):
    try:
        return json.loads(body) if body else default
    except ValueError:
        return default


def text(body):
    return body[:600].decode("utf-8", "replace")


async def route(method, target, body, bot_id):
    url = urlparse(target)
    if url.path.startswith("/_ctl/"):
        return await control(url.path, {k: v[0] for k, v in parse_qs(url.query).items()})
    p = url.path.removeprefix("/api/v10").removeprefix("/api/v9")
    record("rest", method=method, path=p)
    return application(p, bot_id) or written(method, p, body) or looked_up(method, p) or (200, {})


def application(p, bot_id):
    """What a bot asks about itself."""
    if p in ("/gateway", "/gateway/bot"):
        limit = {"total": 1000, "remaining": 1000, "reset_after": 0, "max_concurrency": 1}
        return 200, {"url": GATEWAY, "shards": 1, "session_start_limit": limit}
    if p == "/users/@me":
        return 200, user(bot_id, f"serenya{bot_id}", bot=True)
    if p in ("/oauth2/applications/@me", "/applications/@me"):
        return 200, {
            "id": str(bot_id),
            "name": "serenya",
            "icon": None,
            "description": "",
            "bot_public": True,
            "bot_require_code_grant": False,
            "verify_key": "00",
            "flags": 0,
            "team": None,
            "owner": user(USER_ID, "owner"),
        }
    return None


def written(method, p, body):
    """What a bot registers or sends."""
    if p == "/users/@me/channels":
        people = [user(USER_ID, "listener")]
        return 200, {"id": "4999", "type": 1, "last_message_id": None, "recipients": people}
    if p.endswith("/emojis"):
        if method != "POST":
            return 200, {"items": []}
        return 201, {
            "id": str(int(time.time() * 1e6)),
            "name": parsed(body, {}).get("name", "e"),
            "roles": [],
            "require_colons": True,
            "managed": False,
            "animated": False,
            "available": True,
        }
    if p.endswith("/commands"):
        commands = parsed(body, [])
        given = {"application_id": str(APP_ID), "version": "1", "default_member_permissions": None}
        return 200, [
            {**c, **given, "id": str(7000 + n), "type": c.get("type", 1)}
            for n, c in enumerate(commands if isinstance(commands, list) else [])
        ]
    if p.startswith("/interactions/") and p.endswith("/callback"):
        record("ack", path=p, body=text(body))
        return 204, None
    if p.startswith("/webhooks/"):
        record("followup", method=method, path=p, body=text(body))
        return 200, message(4000)
    if p.startswith("/channels/") and p.endswith("/messages"):
        record("message", path=p, body=text(body))
        return 200, message(int(p.split("/")[2]))
    if method == "PUT" and "/reactions/" in p or p.endswith("/typing"):
        return 204, None
    return None


def looked_up(method, p):
    """Channels, people and servers by their number."""
    if method != "GET":
        return None
    if p.startswith("/channels/") and p.count("/") == 2:
        cid = int(p.split("/")[2])
        return 200, channel(cid, guild_id(cid % 1000), 2 if cid < 4000 else 0, "c")
    if p.startswith("/users/"):
        return 200, user(int(p.split("/")[2]), "listener")
    if p.startswith("/guilds/"):
        return 404, {"code": 10004, "message": "unknown"}
    return None


async def control(path, q):
    global interaction_id
    if path == "/_ctl/events":
        return 200, {"events": events}
    if path in ("/_ctl/play", "/_ctl/command"):
        i = int(q.get("guild", 0))
        name = q.get("name", "play")
        options = []
        if name == "play":
            options = [{"name": "query", "type": 3, "value": q["query"]}]
        if "opts" in q:
            options = json.loads(q["opts"])
        interaction_id += 1
        gid = guild_id(i)
        payload = {
            "id": str(interaction_id),
            "application_id": "1001",
            "type": 2,
            "data": {"id": "7000", "name": name, "type": 1, "options": options},
            "guild_id": str(gid),
            "channel_id": str(4000 + i),
            "channel": channel(4000 + i, gid, 0, "text"),
            "member": member(gid, user(USER_ID + i, "listener")),
            "token": f"tok{interaction_id}",
            "version": 1,
            "app_permissions": ALL_PERMS,
            "locale": "en-US",
            "guild_locale": "en-US",
            "entitlements": [],
            "authorizing_integration_owners": {"0": str(gid)},
            "context": 0,
            "attachment_size_limit": 26214400,
        }
        record("command", guild=i, name=name, id=interaction_id)
        await dispatch("INTERACTION_CREATE", payload)
        return 200, {"id": interaction_id}
    if path == "/_ctl/message":
        # A message typed by the listener of one guild.
        i, gid = int(q["guild"]), guild_id(int(q["guild"]))
        interaction_id += 1
        m = message(4000 + i, q["text"])
        who = user(USER_ID + i, "listener")
        m.update(
            id=str((int(time.time() * 1000) - 1420070400000 << 22) + interaction_id % 4096),
            author=who,
            guild_id=str(gid),
            nonce=None,
            member={k: v for k, v in member(gid, who).items() if k != "user"},
        )
        record("command", guild=i, name=q["text"].split(" ")[0], id=interaction_id)
        await dispatch("MESSAGE_CREATE", m)
        return 200, {"id": interaction_id}
    if path == "/_ctl/said":
        # The first thing the bot wrote in a guild's text channel after a command.
        i = int(q["id"])
        sent = next((e["ns"] for e in reversed(events) if e["kind"] == "command" and e["id"] == i), None)
        at = f"/channels/{4000 + int(q['guild'])}/messages"
        ack = next(
            (
                e["ns"]
                for e in events
                if e["kind"] == "message" and e["path"] == at and sent and e["ns"] > sent
            ),
            None,
        )
        return 200, {"sent": sent, "ack": ack}
    if path == "/_ctl/answer":
        i = int(q["id"])
        sent = next((e["ns"] for e in reversed(events) if e["kind"] == "command" and e["id"] == i), None)
        ack = next(
            (e["ns"] for e in reversed(events) if e["kind"] == "ack" and e["path"].split("/")[2] == q["id"]),
            None,
        )
        return 200, {"sent": sent, "ack": ack}
    return 404, {}


# ---------------------------------------------------------------- gateway


async def dispatch(t, d, ws=None):
    targets = [ws] if ws else [s for s in gateway_sockets if getattr(s, "bot_id", None) == 1001]
    for sock in targets:
        sock.seq = getattr(sock, "seq", 0) + 1
        frame = json.dumps({"op": 0, "t": t, "s": sock.seq, "d": d})
        try:
            await sock.send(frame)
        except websockets.ConnectionClosed:
            pass


async def gateway(ws):
    gateway_sockets.append(ws)
    bot_id = BOT_ID
    await ws.send(json.dumps({"op": 10, "d": {"heartbeat_interval": 41250}}))
    try:
        async for raw in ws:
            msg = json.loads(raw)
            op = msg.get("op")
            if op != 1:
                record("gw_in", op=op, bot=getattr(ws, "bot_id", None))
            if op == 1:
                await ws.send(json.dumps({"op": 11}))
            elif op == 6:
                await ws.send(json.dumps({"op": 9, "d": False}))
            elif op == 2:
                bot_id = bot_id_of(msg["d"].get("token"))
                ws.bot_id = bot_id
                record("identify", bot=bot_id)
                await dispatch(
                    "READY",
                    {
                        "v": 10,
                        "user": user(bot_id, f"serenya{bot_id}", bot=True),
                        "guilds": [{"id": str(guild_id(i)), "unavailable": True} for i in range(GUILDS)],
                        "session_id": "sess",
                        "resume_gateway_url": GATEWAY,
                        "shard": [0, 1],
                        "application": {"id": str(bot_id), "flags": 0},
                    },
                    ws,
                )
                for i in range(GUILDS):
                    await dispatch("GUILD_CREATE", guild(i, bot_id), ws)
                record("guilds_sent")
            elif op == 8:
                d = msg["d"]
                for gid in d["guild_id"] if isinstance(d["guild_id"], list) else [d["guild_id"]]:
                    g = guild(int(gid) - 2000, bot_id)
                    await dispatch(
                        "GUILD_MEMBERS_CHUNK",
                        {
                            "guild_id": str(gid),
                            "members": g["members"],
                            "chunk_index": 0,
                            "chunk_count": 1,
                            "nonce": d.get("nonce"),
                            "not_found": [],
                        },
                        ws,
                    )
            elif op == 4:
                d = msg["d"]
                gid = int(d["guild_id"])
                cid = d.get("channel_id")
                record("voice_op4", guild=gid, channel=cid)
                # Muting or deafening itself in the same channel changes its state, not its voice server.
                state = voice_state(gid, cid, bot_id, "vsess")
                state.update(self_deaf=bool(d.get("self_deaf")), self_mute=bool(d.get("self_mute")))
                before = own_voice.get((bot_id, gid))
                own_voice[bot_id, gid] = now = (str(cid), state["self_deaf"], state["self_mute"])
                await dispatch("VOICE_STATE_UPDATE", state, ws)
                if cid and not (before and before != now and before[0] == now[0]):
                    await dispatch(
                        "VOICE_SERVER_UPDATE",
                        {"token": "vtok", "guild_id": str(gid), "endpoint": os.environ["FAKE_VOICE"]},
                        ws,
                    )
    finally:
        record("gw_closed", bot=getattr(ws, "bot_id", None), code=ws.close_code)
        gateway_sockets.remove(ws)


own_voice = {}  # (bot, guild): channel, deaf, mute


async def main():
    await asyncio.start_server(rest, HOST, REST_PORT)
    await websockets.serve(gateway, HOST, GW_PORT, max_size=None)
    if TLS:
        import ssl

        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(TLS)
        await asyncio.start_server(rest, HOST, 443, ssl=ctx)
        await websockets.serve(gateway, os.environ["FAKE_GATEWAY_IP"], 443, max_size=None, ssl=ctx)

        # The voice server on its own address, as some libraries drop the port of the endpoint.
        async def relay(reader, writer):
            r2, w2 = await asyncio.open_connection("127.0.0.1", 8096)

            async def pump(a, b):
                try:
                    while data := await a.read(65536):
                        b.write(data)
                        await b.drain()
                except OSError:
                    pass
                finally:
                    b.close()

            await asyncio.gather(pump(reader, w2), pump(r2, writer))

        await asyncio.start_server(relay, os.environ["FAKE_VOICE_IP"], 443)
    print("fake discord ready", flush=True)
    await asyncio.Future()


if __name__ == "__main__":
    asyncio.run(main())
