"""The seeded Jellyfin mock's contracts, over real HTTP against an in-process server."""
import json
import os
import pathlib
import struct
import tempfile
import threading
import unittest
import unittest.mock
import urllib.error
import urllib.request
import zlib
from urllib.parse import quote

import mock_jf
from mock_jf import (EXTRA_MEDIA_KEY, REFUSED_KEY, V1_KEY, V2_KEY, CatalogLibrary, SeededLibrary as Library,
                     blurhash, json_bytes, make_server)

# The server is on loopback; a proxy from the environment must not be asked for it.
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


class Server:
    def __init__(self, seed=1, **media):
        self.httpd = make_server("127.0.0.1", 0, seed, **media)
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

    def test_one_film_is_refused_playback_and_the_rest_play(self):
        answers = {key(m): self.server.raw(f"/Items/{m['Id']}/PlaybackInfo", "POST", {})
                   for m in self.get(MOVIES)["Items"] if key(m) in (1001, REFUSED_KEY)}
        self.assertEqual(json.loads(answers[REFUSED_KEY]), {"MediaSources": [], "ErrorCode": "NoCompatibleStream"})
        self.assertTrue(json.loads(answers[1001])["MediaSources"])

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
        # never the machine's own name: tools/mock-guest.py knows the mock by this one, and a
        # recording taken against it keeps it
        self.assertEqual(self.get("/System/Info/Public")["ServerName"], "s00000001")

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


PROBED = {"format": {"duration": "150.0"}, "streams": [
    {"index": 0, "codec_type": "video", "codec_name": "h264", "width": 1920, "height": 1080,
     "avg_frame_rate": "24/1", "pix_fmt": "yuv420p", "disposition": {"default": 1}},
    {"index": 1, "codec_type": "audio", "codec_name": "ac3", "channels": 2, "tags": {"language": "eng"}},
    {"index": 2, "codec_type": "attachment"}]}


class PlayableFiles(unittest.TestCase):
    """ffprobe is stubbed: what is under test is what the mock makes of its answer."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = pathlib.Path(folder.name)
        for name in ("mockverify-v1.mkv", "mockverify-v2.mkv", "clip.mp4"):
            (self.folder / name).write_bytes(bytes(range(100)))
        (self.folder / "mockverify-v2.eng.srt").write_text("sidecar")
        (self.folder / "clip.ass").write_text("styled")
        real = Library._probe
        self.addCleanup(setattr, Library, "_probe", real)
        Library._probe = lambda _, path: PROBED
        self.server = Server(None, media=self.folder, extra_media=[self.folder / "clip.mp4"])
        self.addCleanup(self.server.close)
        self.items = {row["_key"]: row for row in self.server.httpd.library.items.values()}

    def source(self, key):
        return json.loads(self.server.raw(f"/Items/{self.items[key]['Id']}/PlaybackInfo", "POST", {}))["MediaSources"][0]

    def fetch(self, path, method="GET", asked=None):
        url = f"http://127.0.0.1:{self.server.httpd.server_address[1]}{path}"
        request = urllib.request.Request(url, method=method, headers={"Range": asked} if asked else {})
        try:
            with OPENER.open(request, timeout=5) as reply:
                return reply.status, dict(reply.headers), reply.read()
        except urllib.error.HTTPError as e:
            return e.code, dict(e.headers), e.read()

    def test_each_file_is_an_item_with_the_streams_it_holds(self):
        self.assertEqual(self.items[V1_KEY]["Type"], "Episode")
        self.assertEqual([s["Type"] for s in self.source(V1_KEY)["MediaStreams"]], ["Video", "Audio"])
        film = self.source(V2_KEY)
        self.assertEqual(film["MediaStreams"][-1]["IsExternal"], True)
        self.assertEqual(film["DefaultSubtitleStreamIndex"], film["MediaStreams"][-1]["Index"])
        extra = self.source(EXTRA_MEDIA_KEY)
        self.assertEqual((extra["Container"], extra["MediaStreams"][-1]["Codec"]), ("mp4", "ass"))

    def test_bytes_are_served_whole_and_by_range(self):
        path = f"/Videos/{self.items[EXTRA_MEDIA_KEY]['Id']}/stream.mp4?static=true"
        status, headers, body = self.fetch(path)
        self.assertEqual((status, headers["Content-Type"], body), (200, "video/mp4", bytes(range(100))))
        for asked, want, span in [("bytes=10-19", bytes(range(10, 20)), "10-19"),
                                  ("bytes=90-", bytes(range(90, 100)), "90-99"),
                                  ("bytes=-5", bytes(range(95, 100)), "95-99"),
                                  ("bytes=98-500", bytes([98, 99]), "98-99")]:
            status, headers, body = self.fetch(path, asked=asked)
            self.assertEqual((status, headers["Content-Range"], body), (206, f"bytes {span}/100", want), asked)
        for asked in ("bytes=100-", "bytes=5-4", "items=0-1", "bytes=-"):
            status, headers, _ = self.fetch(path, asked=asked)
            self.assertEqual((status, headers["Content-Range"]), (416, "bytes */100"), asked)
        status, headers, body = self.fetch(path, "HEAD")
        self.assertEqual((status, headers["Content-Length"], body), (200, "100", b""))

    def test_a_sidecar_is_served_where_the_client_builds_its_address(self):
        row = self.items[V2_KEY]
        index = self.source(V2_KEY)["MediaStreams"][-1]["Index"]
        path = f"/Videos/{row['Id']}/{row['Id']}/Subtitles/{index}/0/Stream.srt"
        self.assertEqual(self.fetch(path)[2], b"sidecar")
        self.assertEqual(self.fetch(path.replace(f"/{index}/0/", "/0/0/"))[0], 404)

    def test_no_media_leaves_the_seeded_library_as_it_was(self):
        plain = Server()
        self.addCleanup(plain.close)
        mine = self.server.httpd.library.items
        self.assertTrue(all(mine[iid] == row for iid, row in plain.httpd.library.items.items()))


CATALOG = pathlib.Path(__file__).resolve().parent / "demo_library" / "catalog.json"


class DemoLibrary(unittest.TestCase):
    """The screenshot library over empty stand-ins for the derived files: no artwork is needed."""

    @classmethod
    def setUpClass(cls):
        folder = tempfile.TemporaryDirectory()
        cls.addClassCleanup(folder.cleanup)
        cache = pathlib.Path(folder.name)
        catalog = json.loads(CATALOG.read_text())
        assets = json.loads((CATALOG.parent / "assets.json").read_text())["assets"]
        records = [(m["id"], m) for m in catalog["movies"]] + [(s["id"], s) for s in catalog["shows"]]
        records += [(f"{s['id']}_{season['index']}_{e['index']}", e) for s in catalog["shows"]
                    for season in s["seasons"] for e in season["episodes"]]
        for slug, rec in records:
            files = [name for field, name in (("poster", "poster.jpg"), ("thumb", "thumb.jpg"), ("art", "art.jpg"),
                                              ("logo", "logo.png")) if field in rec]
            files += ["stand-in.mp4"] if rec.get("stand_in") else []
            (cache / "derived" / slug).mkdir(parents=True, exist_ok=True)
            for name in files:
                (cache / "derived" / slug / name).write_bytes(b"")
        (cache / "src").mkdir()
        for m in catalog["movies"]:
            if "media" in m:
                extension = assets[m["media"]]["url"].rsplit(".", 1)[-1].lower()
                (cache / "src" / f"{m['media']}.{extension}").write_bytes(b"film")
        probed = {**PROBED, "format": {"duration": "888.064"}}  # long enough for Sintel's chapters
        for owner, name, stub in ((Library, "_probe", lambda _, path: probed),
                                  (CatalogLibrary, "_blur_of", staticmethod(lambda path: "000000"))):
            cls.addClassCleanup(setattr, owner, name, owner.__dict__[name])
            setattr(owner, name, stub)
        cls.cache, cls.catalog = cache, catalog
        cls.lib = CatalogLibrary(CATALOG, cache)
        cls.rows = {row["_key"]: row for row in cls.lib.items.values()}

    def names(self, answer):
        return [row["Name"] for row in answer["Items"]] if isinstance(answer, dict) else [r["Name"] for r in answer]

    def test_the_keys_the_scenes_name(self):
        self.assertEqual([self.rows[k]["Name"] for k in (102, 105, 2011002, 2011003)],
                         ["Sintel", "Tears of Steel", "Gran Dillama", "Llamigos"])
        self.assertEqual(self.rows[102]["_file"].name, "sintel-film.mp4")

    def test_continue_watching_opens_on_the_hero_and_newest_is_by_date_added(self):
        movies = self.lib.views[0]["Id"]
        self.assertEqual(self.names(self.lib.get("/UserItems/Resume", {"parentid": movies}))[:2], ["Sintel", "Spring"])
        self.assertEqual(self.names(self.lib.get("/Items/Latest", {"parentid": movies, "limit": "3"})),
                         ["Singularity", "Charge", "Sprite Fright"])

    def test_a_collection_keeps_its_custom_order(self):
        box = next(r for r in self.lib.of("BoxSet") if r["Name"] == "Blender Open Movies")
        self.assertEqual(self.names(self.lib.get("/Items", {"parentid": box["Id"]}))[:3],
                         ["Singularity", "Charge", "Wing It!"])

    def deck(self, lib):
        return self.names(lib.get("/UserItems/Resume", {"parentid": lib.views[0]["Id"]}))

    def test_hero_heads_continue_watching_and_the_rest_keep_their_order(self):
        for film in self.catalog["hero_alternatives"]:
            with self.subTest(hero=film):
                lib = CatalogLibrary(CATALOG, self.cache, hero=film)
                name = lib.by_slug[film]["Name"]
                self.assertEqual(self.deck(lib), [name] + [n for n in self.deck(self.lib) if n != name])

    def test_an_unknown_hero_is_refused(self):
        with self.assertRaisesRegex(ValueError, "no-such-film"):
            CatalogLibrary(CATALOG, self.cache, hero="no-such-film")

    def test_derived_artwork_is_served_and_a_missing_picture_is_a_404(self):
        with unittest.mock.patch.dict(os.environ, {"NJ_DEMO_CACHE": str(self.cache)}):
            server = Server(None, catalog=CATALOG)
        self.addCleanup(server.close)
        film = self.lib.by_slug[self.catalog["hero"]]["Id"]
        bare = next(row["Id"] for row in self.lib.of("Movie") if "Logo" not in row["ImageTags"])
        scaled = []
        with unittest.mock.patch.object(mock_jf.subprocess, "check_output",
                                        lambda argv: scaled.append(argv) or b"a picture"):
            self.assertEqual(server.raw(f"/Items/{film}/Images/Primary?maxWidth=300&maxHeight=450"), b"a picture")
            for path in (f"/Items/{bare}/Images/Logo?maxWidth=600", f"/Items/{'9' * 32}/Images/Primary"):
                with self.subTest(path), self.assertRaisesRegex(urllib.error.HTTPError, "404"):
                    server.raw(path)
        self.assertEqual(len(scaled), 1)
        self.assertIn("poster.jpg", " ".join(scaled[0]))

    def test_two_runs_answer_the_same_bytes(self):
        other = CatalogLibrary(CATALOG, self.cache)
        for lib_path in (("/UserItems/Resume", {}), ("/Items/Latest", {}),
                         ("/Items", {"recursive": "true", "includeitemtypes": "Movie,Series,BoxSet"})):
            with self.subTest(lib_path[0]):
                answers = [json_bytes(lib.get(lib_path[0], {"parentid": lib.views[0]["Id"], **lib_path[1]}))
                           for lib in (self.lib, other)]
                self.assertEqual(*answers)
        self.assertEqual(json_bytes(list(self.lib.items)), json_bytes(list(other.items)))


class BlurHash(unittest.TestCase):
    def test_a_flat_picture_is_its_own_average_and_nothing_else(self):
        # the size flag (4x3), then past the peak digit the average colour in four
        hashed = blurhash(bytes([255, 0, 0]) * 64, 8, 8)
        self.assertEqual((hashed[0], hashed[2:6], len(hashed)), ("L", "TI:j", 28))


class FixedAnswers(unittest.TestCase):
    def test_an_items_collections_are_those_that_list_it(self):
        server = Server(None)
        self.addCleanup(server.close)
        movie, video = "c" * 32, "8" * 32
        found = server.get(f"/Items/{movie}/Collections")["Items"]
        self.assertEqual([c["Type"] for c in found], ["BoxSet"])
        self.assertEqual(server.get(f"/Items/{found[0]['Id']}")["Type"], "BoxSet")
        self.assertEqual(server.get(f"/Items/{video}/Collections")["Items"], [])

    def test_latest_and_filters_are_not_taken_for_an_item(self):
        server = Server(None)
        self.addCleanup(server.close)
        self.assertEqual([i["Type"] for i in server.get("/Items/Latest")], ["Movie"])
        self.assertEqual(server.get("/Items/Filters2"), {"Genres": []})


if __name__ == "__main__":
    unittest.main()
