"""Build a three-joint kinematic reference from a pinned Open Duck Mini source.

Requires Python 3.10+, NumPy and Pillow. No network or motor access.
This exports reference geometry, not Alia mounting parts or a dynamics model.
"""

import argparse
import copy
import hashlib
import itertools
import json
import math
from pathlib import Path
import struct
import xml.etree.ElementTree as ET
import zipfile

import numpy as np
from PIL import Image, ImageDraw, ImageFont


COMMIT = "b23317a485b3cec7d8417f352478778b3475173c"
SOURCE_DIR = "mini_bdx/robots/open_duck_mini_v2"
JOINTS = ("head_pitch", "head_yaw", "head_roll")
LINKS = ("neck_pitch_assembly", "head_pitch_to_yaw", "neck_yaw_assembly", "head_assembly")
LIMITS = ((-25, 25), (-45, 45), (-15, 15))
COLORS = ((85, 105, 120), (36, 134, 156), (203, 132, 51), (133, 106, 161))
MESH_DTYPE = np.dtype([("normal", "<f4", 3), ("vertices", "<f4", (3, 3)), ("attribute", "<u2")])


def rotation(rpy):
    r, p, y = rpy
    cr, sr, cp, sp, cy, sy = math.cos(r), math.sin(r), math.cos(p), math.sin(p), math.cos(y), math.sin(y)
    return np.array([[cy, -sy, 0], [sy, cy, 0], [0, 0, 1]]) @ np.array(
        [[cp, 0, sp], [0, 1, 0], [-sp, 0, cp]]
    ) @ np.array([[1, 0, 0], [0, cr, -sr], [0, sr, cr]])


def transform(xyz=(0, 0, 0), rpy=(0, 0, 0)):
    result = np.eye(4)
    result[:3, :3] = rotation(rpy)
    result[:3, 3] = xyz
    return result


def origin(element):
    node = element.find("origin")
    if node is None:
        return np.eye(4)
    return transform(
        list(map(float, node.get("xyz", "0 0 0").split())),
        list(map(float, node.get("rpy", "0 0 0").split())),
    )


def write_origin(element, matrix):
    old = element.find("origin")
    if old is not None:
        element.remove(old)
    r = matrix[:3, :3]
    p = math.atan2(-r[2, 0], math.hypot(r[0, 0], r[1, 0]))
    if abs(math.cos(p)) > 1e-8:
        angles = (math.atan2(r[2, 1], r[2, 2]), p, math.atan2(r[1, 0], r[0, 0]))
    else:
        angles = (math.atan2(-r[1, 2], r[1, 1]), p, 0)
    ET.SubElement(element, "origin", xyz=" ".join(f"{v:.12g}" for v in matrix[:3, 3]),
                  rpy=" ".join(f"{v:.12g}" for v in angles))


def vertices(path):
    data = path.read_bytes()
    count = struct.unpack_from("<I", data, 80)[0]
    if len(data) != 84 + count * 50:
        raise ValueError(f"Invalid binary STL length: {path}")
    result = np.frombuffer(data, dtype=MESH_DTYPE, offset=84)["vertices"].astype(float)
    if not np.isfinite(result).all():
        raise ValueError(f"Non-finite STL: {path}")
    return result


def move(points, matrix):
    return points @ matrix[:3, :3].T + matrix[:3, 3]


def forward(model, angles):
    poses = {LINKS[0]: np.eye(4)}
    axes, centers = [], []
    for name, angle in zip(JOINTS, angles):
        joint = model.find(f"joint[@name='{name}']")
        frame = poses[joint.find("parent").get("link")] @ origin(joint)
        axis = np.array(list(map(float, joint.find("axis").get("xyz").split())))
        assert np.allclose(axis, (0, 0, 1)), "Expected the pinned source's local Z joint axes"
        axes.append(frame[:3, :3] @ axis)
        centers.append(frame[:3, 3])
        poses[joint.find("child").get("link")] = frame @ transform(rpy=(0, 0, angle))
    return poses, np.array(axes).T, np.array(centers)


def build_model(source):
    upstream = ET.parse(source / SOURCE_DIR / "robot.urdf").getroot()
    model = ET.Element("robot", name="alia_three_axis_kinematic_reference")
    model.append(ET.Comment("Derived from Open Duck Mini " + COMMIT + "; Apache-2.0. Kinematics only."))
    material_names = set()
    # Alia study frame: origin at first joint, x forward, y left, z up.
    base = transform(xyz=(0, 0, -0.066), rpy=(math.pi / 2, 0, 0))
    for index, name in enumerate(LINKS):
        old = upstream.find(f"link[@name='{name}']")
        link = ET.SubElement(model, "link", name=name)
        for visual in old.findall("visual"):
            filename = Path(visual.find("geometry/mesh").get("filename")).name
            if index == 0 and filename.startswith("neck_"):
                continue
            if index == 3 and filename not in {
                "head_roll_mount.stl", "roll_bearing.stl", "drive_palonier.stl", "passive_palonier.stl",
                "wj-wk00-0122topcabinetcase_95.stl", "wj-wk00-0123middlecase_56.stl", "wj-wk00-0124bottomcase_45.stl",
            }:
                continue
            visual = copy.deepcopy(visual)
            visual.find("geometry/mesh").set("filename", "meshes/" + filename)
            if index == 0:
                write_origin(visual, base @ origin(visual))
            if visual.find("material") is not None:
                material_names.add(visual.find("material").get("name"))
            link.append(visual)
    for index, name in enumerate(JOINTS):
        joint = copy.deepcopy(upstream.find(f"joint[@name='{name}']"))
        if index == 0:
            write_origin(joint, base @ origin(joint))
        lower, upper = LIMITS[index]
        joint.find("limit").attrib.update(lower=str(math.radians(lower)), upper=str(math.radians(upper)),
                                          effort="0.4903325", velocity=str(math.radians(10)))
        model.append(joint)
    for material in upstream.findall("material"):
        if material.get("name") in material_names:
            model.append(copy.deepcopy(material))
    # The source visual model keeps horns with cases. Put horns on the part
    # they attach to so they do not incorrectly rotate with a moving case.
    for index, joint_name in enumerate(JOINTS):
        joint = model.find(f"joint[@name='{joint_name}']")
        parent = model.find(f"link[@name='{LINKS[index]}']")
        child = model.find(f"link[@name='{LINKS[index + 1]}']")
        donor, receiver = (parent, child) if index == 0 else (child, parent)
        conversion = np.linalg.inv(origin(joint)) if index == 0 else origin(joint)
        for visual in list(donor.findall("visual")):
            if Path(visual.find("geometry/mesh").get("filename")).name not in {"drive_palonier.stl", "passive_palonier.stl"}:
                continue
            write_origin(visual, conversion @ origin(visual))
            donor.remove(visual)
            receiver.append(visual)
    ET.indent(model)
    return model, upstream, base


def mesh_instances(model, source):
    cache, instances = {}, []
    for index, link in enumerate(model.findall("link")):
        for visual in link.findall("visual"):
            name = Path(visual.find("geometry/mesh").get("filename")).name
            cache.setdefault(name, vertices(source / SOURCE_DIR / name))
            instances.append((link.get("name"), name, origin(visual), index))
    return cache, instances


def render_preview(path, model, cache, instances):
    width, height = 1500, 1020
    image = Image.new("RGB", (width, height), (249, 250, 251))
    draw = ImageDraw.Draw(image)
    font_path = Path("/System/Library/Fonts/Supplemental/Arial.ttf")
    font = ImageFont.truetype(str(font_path), 23) if font_path.exists() else ImageFont.load_default(size=23)
    small = ImageFont.truetype(str(font_path), 18) if font_path.exists() else ImageFont.load_default(size=18)
    draw.text((42, 24), "Alia / three-servo neck reference", fill=(35, 47, 58), font=font)
    draw.text((42, 62), "Source geometry; custom base and head carrier are not included", fill=(75, 84, 92), font=small)
    light = np.array([0.25, -0.35, 1.0]); light /= np.linalg.norm(light)
    camera = rotation((math.radians(65), 0, math.radians(-140)))
    for panel, degrees in enumerate(((0, 0, 0), (20, 30, 12))):
        poses, _, _ = forward(model, np.radians(degrees))
        chunks, colors = [], []
        for link, name, local, color_index in instances:
            tris = move(cache[name], poses[link] @ local) * 1000
            if name.startswith("wj-"):
                color = np.array((66, 72, 79), dtype=float)
            elif "palonier" in name or "bearing" in name:
                color = np.array((156, 164, 170), dtype=float)
            else:
                color = np.array(COLORS[color_index], dtype=float)
            normals = np.cross(tris[:, 1] - tris[:, 0], tris[:, 2] - tris[:, 0])
            lengths = np.linalg.norm(normals, axis=1)
            normals /= np.maximum(lengths[:, None], 1e-20)
            shades = 0.58 + 0.42 * np.abs(normals @ light)
            chunks.append(tris @ camera.T)
            colors.append(np.clip(color[None, :] * shades[:, None], 0, 255).astype(np.uint8))
        tris = np.concatenate(chunks)
        rgb = np.concatenate(colors)
        # Same orthographic scale for both panels; centered per pose.
        low, high = tris[:, :, :2].min(axis=(0, 1)), tris[:, :, :2].max(axis=(0, 1))
        center = (low + high) / 2
        scale = 4.8
        points = (tris[:, :, :2] - center) * np.array([scale, -scale])
        points += (375 + panel * 750, 460)
        for i in np.argsort(tris[:, :, 2].mean(axis=1)):
            draw.polygon([tuple(p) for p in points[i]], fill=tuple(rgb[i]))
        draw.text((60 + panel * 750, 830), f"P {degrees[0]} deg   Y {degrees[1]} deg   R {degrees[2]} deg",
                  fill=(35, 47, 58), font=font)
    draw.text((42, 908), "Teal: pitch bracket   Amber: yaw bracket   Purple: roll mount   Grey: purchased parts",
              fill=(65, 75, 83), font=small)
    draw.text((42, 944), "Study angles only. No load, collision, fit or motor test is implied.", fill=(65, 75, 83), font=small)
    image.save(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="Directory containing the pinned upstream source files")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    # Verify original bytes against the Git tree before interpreting geometry.
    tree = json.loads((args.source / "upstream-tree.json").read_text())
    assert tree["sha"] == COMMIT and tree.get("truncated") is False
    upstream_hashes = {item["path"]: item["sha"] for item in tree["tree"] if item["type"] == "blob"}
    model, upstream, base = build_model(args.source)
    cache, instances = mesh_instances(model, args.source)
    source_files = ["LICENSE", SOURCE_DIR + "/robot.urdf"] + [SOURCE_DIR + "/" + name for name in sorted(cache)]
    checksums = {}
    for name in source_files:
        data = (args.source / name).read_bytes()
        git_hash = hashlib.sha1(f"blob {len(data)}\0".encode() + data).hexdigest()
        assert git_hash == upstream_hashes[name], f"Pinned source mismatch: {name}"
        checksums[name] = hashlib.sha256(data).hexdigest()
    assert len(model.findall("joint[@type='revolute']")) == 3
    assert len(model.findall("link")) == 4
    assert sum(name == "wj-wk00-0123middlecase_56.stl" for _, name, _, _ in instances) == 3
    assert model.find("joint[@name='neck_pitch']") is None
    assert all(model.find(f"link[@name='{joint.find('parent').get('link')}']") is not None for joint in model.findall("joint"))
    poses, axes, centers = forward(model, (0, 0, 0))
    assert np.linalg.matrix_rank(axes) == 3 and np.isclose(abs(np.linalg.det(axes)), 1)
    # Compare every neutral visual against the original; moving horns must not
    # alter their original assembled location.
    upstream_poses = {LINKS[0]: base}
    for name in JOINTS:
        joint = upstream.find(f"joint[@name='{name}']")
        upstream_poses[joint.find("child").get("link")] = upstream_poses[joint.find("parent").get("link")] @ origin(joint)
    max_alignment_error = 0.0
    for link, name, local, _ in instances:
        actual = poses[link] @ local
        candidates = [upstream_poses[l] @ origin(v) for l in LINKS
                      for v in upstream.find(f"link[@name='{l}']").findall("visual")
                      if Path(v.find("geometry/mesh").get("filename")).name == name]
        error = min(np.max(np.abs(actual - candidate)) for candidate in candidates)
        max_alignment_error = max(max_alignment_error, float(error))
        assert error < 1e-8, (link, name, error)
    all_vertices = np.concatenate([move(cache[name], poses[link] @ local).reshape(-1, 3) for link, name, local, _ in instances])
    singular_values, determinants = [], []
    count = 0
    for degrees in itertools.product(*(range(lo, hi + 1, 5) for lo, hi in LIMITS)):
        _, matrix, _ = forward(model, np.radians(degrees))
        determinants.append(abs(float(np.linalg.det(matrix))))
        singular_values.append(float(np.linalg.svd(matrix, compute_uv=False).min()))
        count += 1
    assert min(singular_values) > 0.5
    bearing_visual = next(item for item in instances if item[1] == "roll_bearing.stl")
    bearing_tris = move(cache["roll_bearing.stl"], bearing_visual[2])
    bearing_center = (bearing_tris.min(axis=(0, 1)) + bearing_tris.max(axis=(0, 1))) / 2
    assert np.linalg.norm(bearing_center[:2]) < 1e-7
    radii = np.linalg.norm(bearing_tris[:, :, :2] - bearing_center[:2], axis=2)
    report = {
        "source_commit": COMMIT,
        "status": "kinematic reference; custom mounts, dynamics and collision validation absent",
        "actuated_joint_count": 3, "servo_body_count": 3,
        "mesh_instance_count": len(instances), "unique_mesh_count": len(cache),
        "frame": "origin at head_pitch; x forward, y left, z up; SI units",
        "neutral_joint_centers_mm": np.round(centers * 1000, 6).tolist(),
        "neutral_joint_axes": np.round(axes.T, 6).tolist(),
        "neutral_geometry_bounds_mm": np.round([all_vertices.min(axis=0) * 1000, all_vertices.max(axis=0) * 1000], 4).tolist(),
        "neutral_geometry_dimensions_mm": np.round(np.ptp(all_vertices, axis=0) * 1000, 4).tolist(),
        "neutral_visual_transform_max_error": max_alignment_error,
        "study_ranges_degrees": dict(zip(JOINTS, LIMITS)),
        "sample_grid_step_degrees": 5, "sample_count": count,
        "minimum_abs_angular_jacobian_determinant": min(determinants),
        "minimum_angular_jacobian_singular_value": min(singular_values),
        "roll_bearing_inner_outer_width_mm": np.round([radii.min() * 2000, radii.max() * 2000, np.ptp(bearing_tris[:, :, 2]) * 1000], 5).tolist(),
        "roll_bearing_center_in_roll_link_mm": np.round(bearing_center * 1000, 6).tolist(),
        "upstream_sha256": checksums,
    }
    (args.output / "verification.json").write_text(json.dumps(report, indent=2) + "\n")
    ET.ElementTree(model).write(args.output / "neck.urdf", encoding="utf-8", xml_declaration=True)
    render_preview(args.output / "preview.png", model, cache, instances)
    # Keep dependencies relative and carry all referenced meshes and license.
    with zipfile.ZipFile(args.output / "alia-neck-3dof-model.zip", "w", zipfile.ZIP_DEFLATED) as archive:
        for file in ("neck.urdf", "verification.json", "preview.png"):
            archive.write(args.output / file, file)
        archive.write(args.source / "LICENSE", "LICENSE")
        archive.write(Path(__file__).with_name("README.md"), "README.md")
        archive.write(Path(__file__), "build_reference.py")
        for name in sorted(cache):
            archive.write(args.source / SOURCE_DIR / name, "meshes/" + name)
    with zipfile.ZipFile(args.output / "alia-neck-3dof-model.zip") as archive:
        assert archive.testzip() is None
        for node in model.findall(".//mesh"):
            assert node.get("filename") in archive.namelist()
    print(json.dumps({key: value for key, value in report.items() if key != "upstream_sha256"}, indent=2))


if __name__ == "__main__":
    main()
