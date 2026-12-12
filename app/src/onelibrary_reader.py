"""Read operator-selected playlists from private catalog snapshots using optional rbox."""
import json
import sys
from collections import Counter
from itertools import zip_longest
from importlib import metadata
from pathlib import Path


def playlists(library):
    nodes = library.get_playlists()
    if len(nodes) > 50000:
        raise ValueError("This reader supports up to 50,000 playlist nodes per catalog.")
    return [
        {"id": node.id, "parent_id": node.parent_id, "name": node.name, "kind": int(node.attribute)}
        for node in sorted(nodes, key=lambda n: (n.parent_id, n.seq, n.id))
    ]


def tracks(library, selected, nodes):
    if selected is None:
        return None
    node = next((n for n in nodes if n["id"] == selected), None)
    if node is None or node["kind"] != 0:
        raise ValueError(f"Select an existing regular playlist (requested ID {selected}).")
    rows = library.get_playlist_contents(selected)
    if len(rows) > 50000:
        raise ValueError("This reader supports up to 50,000 playable entries per playlist.")
    return [{"id": row.id, "title": row.title or "", "path": row.path or ""} for row in rows]


def playlist_key(nodes, selected):
    # IDs are local to each catalog. Compare literal names from the implicit root
    # to the selected playlist; never guess across duplicate names or invalid trees.
    by_id = {node["id"]: node for node in nodes}
    if len(by_id) != len(nodes):
        return None
    siblings = Counter((node["parent_id"], node["name"]) for node in nodes)
    names, seen = [], set()
    while selected != 0:
        node = by_id.get(selected)
        if (node is None or selected in seen or not node["name"]
                or node["kind"] != (1 if names else 0)
                or siblings[node["parent_id"], node["name"]] != 1):
            return None
        seen.add(selected)
        names.append(node["name"])
        selected = node["parent_id"]
    return tuple(reversed(names)) or None


def preview(one_nodes, one_id, classic_nodes, classic_id, one_paths, classic_paths):
    one_key, classic_key = playlist_key(one_nodes, one_id), playlist_key(classic_nodes, classic_id)
    if one_key is None or classic_key is None:
        relation = "unresolved_playlist_path"
    else:
        relation = "same_playlist_path" if one_key == classic_key else "different_playlist_path"
    first = count = 0
    if not all(one_paths) or not all(classic_paths):
        # An empty path means we don't know enough to make a difference claim.
        difference = "indeterminate"
    elif one_paths == classic_paths:
        difference = "no_resolved_difference"
    else:
        difference = "order_only" if Counter(one_paths) == Counter(classic_paths) else "membership_or_repeats"
        for index, (one, classic) in enumerate(zip_longest(one_paths, classic_paths), 1):
            if one != classic:
                first = first or index
                count += 1
    return dict(
        relation=relation,
        difference=difference,
        first_differing_position=first or None,
        differing_positions=count,
        recommendation="keep_both" if relation == "same_playlist_path" and count else None,
    )


def open_supported_one(folder):
    from rbox import OneLibrary
    one = OneLibrary.from_path(str(folder / "exportLibrary.db"))
    properties = one.get_properties()
    if not properties or any(prop.db_version != 1000 for prop in properties):
        raise ValueError("Unsupported OneLibrary property.dbVersion (this reader supports 1000).")
    return one


def read_payload(folder):
    """Return only bounded audio references and cue evidence, not cue metadata."""
    one = open_supported_one(folder)
    tracks = one.get_contents()
    if len(tracks) > 50000:
        raise ValueError("The OneLibrary check supports up to 50,000 tracks.")
    rows = {}
    for track in tracks:
        if track.id in rows:
            raise ValueError("OneLibrary contains duplicate track IDs.")
        rows[track.id] = {"path": track.path, "cues": 0, "unknown_cues": 0}
    cues = one.get_cues()
    if len(cues) > 500000:
        raise ValueError("The OneLibrary check supports up to 500,000 cues.")
    orphan_cues = 0
    for cue in cues:
        row = rows.get(cue.content_id)
        if row is None:
            orphan_cues += 1
        elif (
            cue.kind is not None and cue.kind >= 0
            and ((cue.in_usec is not None and cue.in_usec >= 0)
                 or (cue.in150_frame_per_sec is not None and cue.in150_frame_per_sec >= 0))
        ):
            row["cues"] += 1
        else:
            row["unknown_cues"] += 1
    return {"tracks": list(rows.values()), "orphan_cues": orphan_cues}


def read(folder, one_id, classic_id):
    from rbox import DeviceLibrary
    one = open_supported_one(folder)
    nodes = playlists(one)
    one_tracks = tracks(one, one_id, nodes)
    classic_nodes = classic_tracks = comparison = conflict_preview = None
    classic_file = folder / "export.pdb"
    if classic_file.exists():
        classic = DeviceLibrary.from_paths(classic_file)
        classic_nodes = playlists(classic)
        classic_tracks = tracks(classic, classic_id, classic_nodes)
    elif classic_id is not None:
        raise ValueError("This export has no classic catalog to compare.")
    if classic_tracks is not None:
        one_paths = [t["path"] for t in one_tracks]
        classic_paths = [t["path"] for t in classic_tracks]
        conflict_preview = preview(nodes, one_id, classic_nodes, classic_id, one_paths, classic_paths)
        if not all(one_paths) or not all(classic_paths):
            comparison = "indeterminate"
        elif one_paths == classic_paths:
            comparison = "same_path_order"
        else:
            comparison = "different_path_order"
    return dict(db_version=1000, one_playlists=nodes, classic_playlists=classic_nodes,
                one_tracks=one_tracks, classic_tracks=classic_tracks, comparison=comparison,
                conflict_preview=conflict_preview)


def main():
    try:
        if metadata.version("rbox") != "0.3.1":
            raise ImportError("The reader requires rbox==0.3.1.")
        folder, *ids = sys.argv[1:]
        if ids == ["--usb-readiness"]:
            report = read_payload(Path(folder))
        else:
            selected, classic = (None if value == "-" else int(value) for value in ids)
            report = read(Path(folder), selected, classic)
        result = json.dumps(report, ensure_ascii=True)
        if len(result) > 16 * 1024 * 1024:
            raise ValueError("This report exceeds the 16 MiB output limit.")
        print(result)
    except (metadata.PackageNotFoundError, ImportError) as error:
        sys.exit(f"Install rbox==0.3.1 in the OneLibrary helper environment. {error}")
    except Exception as error:
        sys.exit(f"Could not inspect the catalog snapshot: {error}")


if __name__ == "__main__":
    main()
