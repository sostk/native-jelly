"""The seeded Jellyfin mock's contracts, over real HTTP against an in-process server."""
import json
import socket
import struct
import threading
import unittest
import urllib.error
import urllib.request
import zlib
from urllib.parse import quote

from mock_jf import USER_ID, make_server

# The server is on loopback; a proxy from the environment must not be asked for it.
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


class Server:
    def __init__(self, seed=1):
        self.httpd = make_server("127.0.0.1", 0, seed)
        self.httpd.RequestHandlerClass.log_message = lambda *a: None
        threading.Thread(target=self.httpd.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True).start()

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()

    def raw(self, path, method="GET", body=None):
        url = f"http://127.0.0.1:{self.httpd.server_address[1]}{path}"
        data = None if body is None else json.dumps(body).encode()
        with OPENER.open(urllib.request.Request(url, data=data, method=method), timeout=5) as reply:
            return reply.read()

    def get(self, path):
        return json.loads(self.raw(path))


def key(item):
    """The client's integer key (rust-modules/src/jf/ids.rs)."""
    return int(item["Id"][:13], 16)


MOVIES = "/Items?IncludeItemTypes=Movie&Recursive=true&SortBy=SortName"


class SeededLibrary(unittest.TestCase):
    def setUp(self):
        self.server = Server()
        self.addCleanup(self.server.close)
        self.views = self.server.get("/UserViews")["Items"]
        self.get = self.server.get

    def library(self, n, kind="Movie"):
        return self.get(f"/Items?ParentId={self.views[n]['Id']}&IncludeItemTypes={kind}&Recursive=true")["Items"]

    def test_one_seed_answers_the_same_and_another_does_not(self):
        twin, other = Server(), Server(2)
        self.addCleanup(twin.close)
        self.addCleanup(other.close)
        for path in ("/UserViews", MOVIES, "/UserItems/Resume", "/Shows/NextUp"):
            self.assertEqual(self.server.raw(path), twin.raw(path), path)
            self.assertNotEqual(self.server.raw(path), other.raw(path), path)

    def test_ids_give_the_keys_the_flows_name(self):
        self.assertEqual([v.get("CollectionType") for v in self.views], ["movies", "tvshows", None, "homevideos"])
        self.assertEqual(min(map(key, self.library(0))), 1001)
        self.assertEqual(min(map(key, self.library(1, "Series"))), 2001)
        everything = self.get("/Items?Recursive=true")["Items"]
        self.assertEqual(len({key(i) for i in everything}), len(everything), "keys are unique")
        self.assertRegex(everything[0]["Name"], r"^s[0-9a-f]{8}$")

    def test_pages_sorts_and_filters(self):
        whole = self.get(MOVIES)["Items"]
        first, second = (self.get(f"{MOVIES}&StartIndex={s}&Limit=60") for s in (0, 60))
        self.assertEqual(first["Items"] + second["Items"], whole[:120])
        self.assertEqual(first["TotalRecordCount"], len(whole))
        self.assertEqual(self.get(f"{MOVIES}&Limit=0")["Items"], [])
        self.assertEqual([i["Name"] for i in whole], sorted(i["Name"] for i in whole))
        newest = self.get(f"{MOVIES.replace('SortName', 'DateCreated')}&SortOrder=Descending")["Items"]
        self.assertEqual([i["DateCreated"] for i in newest],
                         sorted((i["DateCreated"] for i in newest), reverse=True))
        unplayed = self.get(f"{MOVIES}&Filters=IsUnplayed")["Items"]
        self.assertTrue(0 < len(unplayed) < len(whole))
        self.assertFalse(any(i["UserData"]["Played"] for i in unplayed))
        genre = self.get(f"/Items/Filters2?ParentId={self.views[0]['Id']}&IncludeItemTypes=Movie")["Genres"][0]
        tagged = self.get(f"{MOVIES}&GenreIds={genre['Id']}")["Items"]
        self.assertTrue(tagged and all(genre["Name"] in i["Genres"] for i in tagged))
        tag = self.get(f"/Items/Filters?ParentId={self.views[0]['Id']}")["Tags"][0]
        self.assertTrue(self.get(f"{MOVIES}&Tags={tag}")["Items"])
        self.assertEqual(self.get(f"{MOVIES}&NameStartsWith=s")["TotalRecordCount"], len(whole))
        self.assertEqual(self.get(f"{MOVIES}&NameStartsWith=a")["TotalRecordCount"], 0)
        self.assertNotIn("MediaSources", whole[0])
        asked = self.get(f"/Items?Ids={whole[1]['Id']},{whole[0]['Id']}&Fields=MediaSources")["Items"]
        self.assertEqual([i["Id"] for i in asked], [whole[1]["Id"], whole[0]["Id"]])
        self.assertIn("MediaSources", asked[0])

    def test_search_people_and_similar(self):
        hits = self.get("/Items?searchTerm=S0&Recursive=true&IncludeItemTypes=Movie")["Items"]
        self.assertTrue(hits and all(i["Name"].startswith("s0") for i in hits))
        detail = self.get(f"/Items/{self.library(0)[0]['Id']}")
        actor = next(p for p in detail["People"] if p["Type"] == "Actor")
        self.assertIn(detail["Id"], [i["Id"] for i in self.get(f"/Items?PersonIds={actor['Id']}&Recursive=true")["Items"]])
        found = self.get(f"/Persons?searchTerm={actor['Name']}")["Items"]
        self.assertEqual([p["Id"] for p in found], [actor["Id"]])
        self.assertEqual(self.get(f"/Items/{actor['Id']}")["Type"], "Person")
        similar = self.get(f"/Items/{detail['Id']}/Similar?Limit=20")["Items"]
        self.assertTrue(similar and detail["Id"] not in [i["Id"] for i in similar])

    def test_an_items_collections_are_those_that_list_it(self):
        boxes = self.get("/Items?IncludeItemTypes=BoxSet&Recursive=true")["Items"]
        members = self.get(f"/Items?ParentId={boxes[0]['Id']}")["Items"]
        self.assertEqual([c["Id"] for c in self.get(f"/Items/{members[0]['Id']}/Collections")["Items"]], [boxes[0]["Id"]])
        self.assertEqual(self.get(f"/Items/{self.library(0)[0]['Id']}/Collections")["Items"], [])

    def test_what_plays_says_that_it_is_video(self):
        """A title chosen on another client is refused unless the item says so."""
        rows = self.get("/Items?IncludeItemTypes=Movie,Episode,Video&Recursive=true")["Items"]
        self.assertEqual({r["Type"] for r in rows}, {"Movie", "Episode", "Video"})
        for row in rows:
            self.assertEqual(self.get(f"/Items/{row['Id']}").get("MediaType"), "Video", row["Type"])

    def test_seasons_and_episodes(self):
        show = self.library(1, "Series")[0]["Id"]
        seasons = self.get(f"/Shows/{show}/Seasons")["Items"]
        self.assertEqual([s["IndexNumber"] for s in seasons], [1, 2])
        episodes = self.get(f"/Shows/{show}/Episodes?SeasonId={seasons[0]['Id']}")["Items"]
        self.assertEqual([e["IndexNumber"] for e in episodes], [1, 2, 3, 4, 5, 6])
        around = self.get(f"/Shows/{show}/Episodes?AdjacentTo={episodes[2]['Id']}&Limit=3")["Items"]
        self.assertEqual(around, self.get(f"/Shows/{show}/Episodes")["Items"][1:4])
        self.assertEqual(len(self.get(f"/Shows/NextUp?SeriesId={show}")["Items"]), 1)

    def test_writes_read_back(self):
        show = self.library(1, "Series")[0]["Id"]
        movie = self.get(f"{MOVIES}&Filters=IsUnplayed")["Items"][0]["Id"]
        for member, field in (("UserPlayedItems", "Played"), ("UserFavoriteItems", "IsFavorite")):
            for method, want in (("POST", True), ("DELETE", False)):
                self.server.raw(f"/{member}/{movie}", method)
                self.assertIs(self.get(f"/Items/{movie}")["UserData"][field], want)
        self.server.raw(f"/UserPlayedItems/{show}", "POST")
        self.assertEqual(self.get(f"/Items/{show}")["UserData"]["UnplayedItemCount"], 0)
        self.server.raw(f"/UserPlayedItems/{movie}", "DELETE")
        data = self.get(f"/Items/{movie}")["UserData"]
        self.assertEqual((data["PlayCount"], data["PlaybackPositionTicks"]), (0, 0))
        self.assertNotIn("LastPlayedDate", data)
        runtime = self.get(f"/Items/{movie}")["RunTimeTicks"]
        report = {"ItemId": movie, "PositionTicks": runtime // 20 - 1}
        self.server.raw("/Sessions/Playing/Progress", "POST", report)
        self.assertNotIn(movie, [i["Id"] for i in self.get("/UserItems/Resume")["Items"]])
        self.server.raw("/Sessions/Playing/Progress", "POST", {**report, "PositionTicks": runtime // 2})
        self.assertEqual(self.get("/UserItems/Resume?Limit=1")["Items"][0]["Id"], movie)
        info = json.loads(self.server.raw(f"/Items/{movie}/PlaybackInfo", "POST", {}))
        self.assertEqual(info["MediaSources"][0]["Id"], movie)

    def test_latest_hides_played_items(self):
        rows = self.get(f"/Items/Latest?ParentId={self.views[0]['Id']}&Limit=200")
        self.assertTrue(rows)
        self.assertFalse(any(i["UserData"]["Played"] for i in rows))

    def test_values_of_one_filter_widen_it_and_filters_narrow_each_other(self):
        whole = self.get(MOVIES)["Items"]
        ids = {g["Name"]: g["Id"] for g in self.get("/Items/Filters2?IncludeItemTypes=Movie")["Genres"]}
        one, two = next(i["Genres"][:2] for i in whole if len(i["Genres"]) > 1)
        tags = self.get("/Items/Filters")["Tags"][:2]

        def asked(query):
            return [i["Id"] for i in self.get(f"{MOVIES}&{query}")["Items"]]

        def having(keep):
            return [i["Id"] for i in whole if keep(i)]

        either = having(lambda i: {one, two} & set(i["Genres"]))
        self.assertEqual(asked(f"GenreIds={ids[one]},{ids[two]}"), either)
        self.assertEqual(asked(f"Genres={quote(f'{one}|{two}')}"), either)
        self.assertEqual(asked(f"GenreIds={ids[one]}&Genres={quote(two)}"),
                         having(lambda i: {one, two} <= set(i["Genres"])))
        self.assertEqual(asked(f"Tags={quote('|'.join(tags))}"), having(lambda i: set(tags) & set(i["Tags"])))

    def test_letter_jump_counts_the_names_before_it(self):
        whole = self.get(MOVIES)["Items"]
        for name, want in (("s", 0), ("t", len(whole)), (whole[5]["SortName"].upper(), 5)):
            self.assertEqual(self.get(f"{MOVIES}&Limit=0&NameLessThan={name}")["TotalRecordCount"], want, name)

    def test_it_names_itself_a_jellyfin_server(self):
        self.assertEqual(self.get("/System/Info/Public")["ProductName"], "Jellyfin Server")

    def test_values_it_cannot_answer_are_recorded(self):
        show = self.library(1, "Series")[0]["Id"]
        movie = self.library(0)[0]["Id"]
        asks = [f"{MOVIES}Nope", f"{MOVIES}&Filters=IsNope", f"{MOVIES}&Limit=many",
                f"{MOVIES}&StartIndex=x", f"/Shows/{show}/Episodes?AdjacentTo={movie}",
                f"/Shows/{show}/Episodes?SortBy=Nope", f"/Items/{movie}/Images/Primary?maxWidth=wide",
                f"{MOVIES}&HasImdbId=true", f"{MOVIES}&AnyProviderIdEquals=Imdb.tt0000001"]
        for path in asks:
            with self.assertRaises(urllib.error.HTTPError) as caught:
                self.server.raw(path)
            self.assertEqual(caught.exception.code, 404, path)
        self.assertEqual(self.server.httpd.unknown, [f"GET {p}" for p in asks])

    def test_playback_reports_it_cannot_place_are_recorded(self):
        path = "/Sessions/Playing/Progress"
        url = f"http://127.0.0.1:{self.server.httpd.server_address[1]}{path}"
        for body in (b"{", b"[]", b"{}", json.dumps({"ItemId": "0" * 32, "PositionTicks": 1}).encode()):
            with self.assertRaises(urllib.error.HTTPError) as caught:
                OPENER.open(urllib.request.Request(url, data=body, method="POST"), timeout=5)
            self.assertEqual(caught.exception.code, 404, body)
        self.assertEqual(self.server.httpd.unknown, [f"POST {path}"] * 4)

    def test_images_decode_inside_the_asked_box(self):
        movie = self.library(0)[0]["Id"]
        for kind in ("Primary", "Backdrop"):
            data = self.server.raw(f"/Items/{movie}/Images/{kind}?maxWidth=300&maxHeight=450")
            self.assertEqual(data[:8], b"\x89PNG\r\n\x1a\n")
            width, height = struct.unpack(">II", data[16:24])
            self.assertTrue(0 < width <= 300 and 0 < height <= 450)
            length = struct.unpack(">I", data[33:37])[0]
            self.assertEqual(len(zlib.decompress(data[41:41 + length])), height * (1 + 3 * width))

    def test_only_unknown_requests_are_recorded(self):
        movie = self.library(0)[0]["Id"]
        with self.assertRaises(urllib.error.HTTPError):
            self.server.raw(f"/Items/{movie}/Images/Logo")
        self.assertEqual(self.server.httpd.unknown, [])
        asks = [("GET", "/Nope?a=1"), ("GET", f"/Items/{'0' * 32}"), ("POST", "/Playlists"),
                ("DELETE", f"/Items/{movie}")]
        for method, path in asks:
            with self.assertRaises(urllib.error.HTTPError) as caught:
                self.server.raw(path, method)
            self.assertEqual(caught.exception.code, 404)
        self.assertEqual(self.server.httpd.unknown, [f"{m} {p}" for m, p in asks])


class FixedAnswers(unittest.TestCase):
    def test_an_items_collections_are_those_that_list_it(self):
        server = Server(None)
        self.addCleanup(server.close)
        movie, video = "c" * 32, "8" * 32
        found = server.get(f"/Items/{movie}/Collections")["Items"]
        self.assertEqual([c["Type"] for c in found], ["BoxSet"])
        self.assertEqual(server.get(f"/Items/{found[0]['Id']}")["Type"], "BoxSet")
        self.assertEqual(server.get(f"/Items/{video}/Collections")["Items"], [])

    def test_what_plays_says_that_it_is_video(self):
        server = Server(None)
        self.addCleanup(server.close)
        for iid in ("c" * 32, "8" * 32):
            self.assertEqual(server.get(f"/Items/{iid}").get("MediaType"), "Video", iid)

    def test_latest_and_filters_are_not_taken_for_an_item(self):
        server = Server(None)
        self.addCleanup(server.close)
        self.assertEqual([i["Type"] for i in server.get("/Items/Latest")], ["Movie"])
        self.assertEqual(server.get("/Items/Filters2"), {"Genres": []})


class Controlled(unittest.TestCase):
    """The app's side of remote control, spoken by hand: the socket, the registration, the commands."""

    def setUp(self):
        self.server = Server()
        self.addCleanup(self.server.close)

    def open(self):
        sock = socket.create_connection(self.server.httpd.server_address, timeout=5)
        self.addCleanup(sock.close)
        sock.sendall(b"GET /socket HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                     b"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n")
        stream = sock.makefile("rb")
        self.addCleanup(stream.close)
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            head += stream.readline()
        self.assertIn(b" 101 ", head)
        self.assertIn(b"Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", head)  # RFC 6455's example
        self.assertEqual(self.message(stream), {"MessageId": "0" * 32, "Data": 60, "MessageType": "ForceKeepAlive"})
        return sock, stream

    def message(self, stream):
        kind, n = stream.read(2)
        self.assertEqual(kind, 0x81)
        return json.loads(stream.read(n if n < 126 else struct.unpack(">H", stream.read(2))[0]))

    def test_an_app_is_controlled_while_it_is_connected_and_registered(self):
        post = lambda path, body=None: self.server.raw(path, "POST", {} if body is None else body)
        sock, stream = self.open()
        self.assertEqual(self.server.get("/Sessions"), [], "connected, not registered")
        with self.assertRaises(urllib.error.HTTPError) as caught:
            post("/Sessions/session1/Playing/Pause")
        self.assertEqual(caught.exception.code, 404)
        post("/Sessions/Capabilities/Full", {"SupportsMediaControl": True, "SupportedCommands": []})

        text = json.dumps({"MessageType": "KeepAlive"}).encode()
        sock.sendall(bytes([0x81, 0x80 | len(text)]) + b"\0\0\0\0" + text)
        self.assertEqual(self.message(stream)["MessageType"], "KeepAlive")

        movie = self.server.get(MOVIES)["Items"][0]["Id"]
        post("/Sessions/Playing", {"ItemId": movie, "PositionTicks": 5, "IsPaused": False, "CanSeek": True})
        [row] = self.server.get("/Sessions")
        self.assertEqual((row["NowPlayingItem"]["Id"], row["PlayState"]["PositionTicks"]), (movie, 5))
        post(f"/Sessions/session1/Playing?playCommand=PlayNow&itemIds={movie},{'a' * 32}&startPositionTicks=5&subtitleStreamIndex=-1")
        self.assertEqual(self.message(stream), {"MessageId": "0" * 32, "MessageType": "Play", "Data": {
            "PlayCommand": "PlayNow", "ItemIds": [movie, "a" * 32], "StartPositionTicks": 5, "SubtitleStreamIndex": -1,
            "ControllingUserId": USER_ID}})
        post("/Sessions/session1/Playing/Seek?seekPositionTicks=600000000")
        asked = self.message(stream)
        self.assertEqual((asked["MessageType"], asked["Data"]["Command"], asked["Data"]["SeekPositionTicks"]),
                         ("Playstate", "Seek", 600000000))
        post("/Sessions/session1/Command", {"Name": "SetSubtitleStreamIndex", "Arguments": {"Index": "-1"}})
        asked = self.message(stream)
        self.assertEqual((asked["MessageType"], asked["Data"]["Name"], asked["Data"]["Arguments"]),
                         ("GeneralCommand", "SetSubtitleStreamIndex", {"Index": "-1"}))
        post("/Sessions/Playing/Stopped", {"ItemId": movie, "PositionTicks": 5})
        self.assertNotIn("NowPlayingItem", self.server.get("/Sessions")[0])

        sock.sendall(b"\x88\x80\0\0\0\0")  # goodbye
        self.assertEqual(stream.read(1), b"", "hung up")
        self.assertEqual(self.server.get("/Sessions"), [])
        self.assertEqual(self.server.httpd.unknown, [])


if __name__ == "__main__":
    unittest.main()
