//! 2D presentation helpers for drawing real `ui.qvm` draw calls.

use ioq3_q3ui::ui_vm::DrawCall;
use ioq3_qcommon::pak::ShaderInfo;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UiVertex {
    pub x: f32,
    pub y: f32,
    pub u: f32,
    pub v: f32,
}

pub(crate) fn texture_candidates(name: &str, info: Option<&ShaderInfo>) -> Vec<String> {
    if name == "white" || name.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(info) = info {
        if let Some(editor) = info.editor_image.as_deref().filter(|s| !s.is_empty()) {
            out.push(editor.to_string());
        }
        if let Some(map) = info
            .map_image
            .as_deref()
            .filter(|s| !s.is_empty() && out.last().is_none_or(|last| last != s))
        {
            out.push(map.to_string());
        }
    }
    if !out.iter().any(|s| s == name) {
        out.push(name.to_string());
    }
    out
}

pub(crate) fn quad_vertices(draw: &DrawCall) -> [UiVertex; 6] {
    let tl = UiVertex {
        x: draw.x,
        y: draw.y,
        u: draw.s0,
        v: draw.t0,
    };
    let tr = UiVertex {
        x: draw.x + draw.w,
        y: draw.y,
        u: draw.s1,
        v: draw.t0,
    };
    let br = UiVertex {
        x: draw.x + draw.w,
        y: draw.y + draw.h,
        u: draw.s1,
        v: draw.t1,
    };
    let bl = UiVertex {
        x: draw.x,
        y: draw.y + draw.h,
        u: draw.s0,
        v: draw.t1,
    };
    [tl, tr, br, tl, br, bl]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ioq3_qcommon::pak::ShaderInfo;

    fn shader(editor: Option<&str>, map: Option<&str>) -> ShaderInfo {
        ShaderInfo {
            editor_image: editor.map(str::to_string),
            map_image: map.map(str::to_string),
            ..ShaderInfo::default()
        }
    }

    #[test]
    fn texture_candidates_white_or_empty_is_empty() {
        assert_eq!(texture_candidates("white", None), Vec::<String>::new());
        assert_eq!(texture_candidates("", None), Vec::<String>::new());
    }

    #[test]
    fn texture_candidates_plain_name_without_info() {
        assert_eq!(
            texture_candidates("gfx/2d/bigchars", None),
            ["gfx/2d/bigchars"]
        );
    }

    #[test]
    fn texture_candidates_with_shader_info() {
        let info = shader(Some("ed.tga"), Some("map.tga"));
        assert_eq!(
            texture_candidates("shader", Some(&info)),
            ["ed.tga", "map.tga", "shader"]
        );

        let dup = shader(Some("same.tga"), Some("same.tga"));
        assert_eq!(
            texture_candidates("shader", Some(&dup)),
            ["same.tga", "shader"]
        );

        let none_map = shader(Some("ed.tga"), None);
        assert_eq!(
            texture_candidates("shader", Some(&none_map)),
            ["ed.tga", "shader"]
        );

        let empty_map = shader(Some("ed.tga"), Some(""));
        assert_eq!(
            texture_candidates("shader", Some(&empty_map)),
            ["ed.tga", "shader"]
        );

        let empty_editor = shader(Some(""), Some("map.tga"));
        assert_eq!(
            texture_candidates("shader", Some(&empty_editor)),
            ["map.tga", "shader"]
        );

        let name_is_image = shader(Some("gfx/2d/bigchars"), None);
        assert_eq!(
            texture_candidates("gfx/2d/bigchars", Some(&name_is_image)),
            ["gfx/2d/bigchars"]
        );
    }

    #[test]
    fn quad_vertices_ordering_and_uv() {
        let draw = DrawCall {
            x: 10.0,
            y: 20.0,
            w: 30.0,
            h: 40.0,
            s0: 0.25,
            t0: 0.5,
            s1: 0.75,
            t1: 1.0,
            shader: 7,
            color: [1.0, 1.0, 1.0, 1.0],
        };
        let verts = quad_vertices(&draw);
        assert_eq!(verts.len(), 6);
        assert_eq!(
            verts[0],
            UiVertex {
                x: 10.0,
                y: 20.0,
                u: 0.25,
                v: 0.5
            }
        );
        assert_eq!(
            verts[1],
            UiVertex {
                x: 40.0,
                y: 20.0,
                u: 0.75,
                v: 0.5
            }
        );
        assert_eq!(
            verts[2],
            UiVertex {
                x: 40.0,
                y: 60.0,
                u: 0.75,
                v: 1.0
            }
        );
        assert_eq!(
            verts[3],
            UiVertex {
                x: 10.0,
                y: 20.0,
                u: 0.25,
                v: 0.5
            }
        );
        assert_eq!(
            verts[4],
            UiVertex {
                x: 40.0,
                y: 60.0,
                u: 0.75,
                v: 1.0
            }
        );
        assert_eq!(
            verts[5],
            UiVertex {
                x: 10.0,
                y: 60.0,
                u: 0.25,
                v: 1.0
            }
        );
    }
}
