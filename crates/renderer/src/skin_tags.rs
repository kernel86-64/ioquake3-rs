//! Articulated MD3 tag-attachment hierarchy and `.skin` multi-surface shader resolution
//! (`code/renderergl1/tr_model.c`, `code/renderergl1/tr_mesh.c`, `code/cgame/cg_ents.c`,
//! `code/cgame/cg_players.c`).
//!
//! Quake III Arena assembles player characters as an articulated hierarchy of separate MD3
//! meshes linked through named attachment tags (`tag_torso`, `tag_head`, `tag_weapon`,
//! `tag_flash`) and overrides per-surface shaders through `.skin` files.
//!
//! # Examples
//!
//! ```
//! use ioq3_qcommon::q_math::AXIS_DEFAULT;
//! use ioq3_renderer::skin_tags::{EntityTransform, attach_to_tag};
//! use ioq3_renderer::types::Orientation;
//!
//! let parent = EntityTransform::new([10.0, 20.0, 30.0], AXIS_DEFAULT);
//! let tag = Orientation {
//!     origin: [0.0, 0.0, 24.0],
//!     axis: AXIS_DEFAULT,
//! };
//! let child = attach_to_tag(&parent, &tag);
//! assert_eq!(child.origin, [10.0, 20.0, 54.0]);
//! ```

use ioq3_qcommon::q_math::{AXIS_DEFAULT, angles_to_axis, matrix_multiply, vector_ma};

use crate::model::{Md3Model, Skin};
use crate::types::{Orientation, QHandle, RF_LIGHTING_ORIGIN, RefEntity, RefEntityType, RefExport};

/// Attachment tag on `lower.md3` where `upper.md3` attaches.
pub const TAG_TORSO: &str = "tag_torso";

/// Attachment tag on `upper.md3` where `head.md3` attaches.
pub const TAG_HEAD: &str = "tag_head";

/// Attachment tag on `upper.md3` where the active weapon MD3 attaches.
pub const TAG_WEAPON: &str = "tag_weapon";

/// Attachment tag on a weapon MD3 where its muzzle flash MD3 attaches.
pub const TAG_FLASH: &str = "tag_flash";

/// World-space position and 3x3 row-major orientation basis of a rendered entity.
///
/// Follows Quake III Arena's coordinate convention where `axis[0]` is forward (`+X`),
/// `axis[1]` is left (`+Y`), and `axis[2]` is up (`+Z`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityTransform {
    /// World-space entity origin `[x, y, z]`.
    pub origin: [f32; 3],
    /// Entity orientation basis rows `[forward, left, up]`.
    pub axis: [[f32; 3]; 3],
}

impl EntityTransform {
    /// Identity transform at the world origin with canonical `[+X, +Y, +Z]` axes.
    pub const IDENTITY: Self = Self {
        origin: [0.0; 3],
        axis: AXIS_DEFAULT,
    };

    /// Construct an entity transform from an explicit world origin and basis matrix.
    pub const fn new(origin: [f32; 3], axis: [[f32; 3]; 3]) -> Self {
        Self { origin, axis }
    }

    /// Construct an entity transform at `origin` with the identity orientation basis.
    pub const fn from_origin(origin: [f32; 3]) -> Self {
        Self {
            origin,
            axis: AXIS_DEFAULT,
        }
    }

    /// Construct an entity transform from a world origin and Q3A `[pitch, yaw, roll]` angles in degrees.
    pub fn from_angles(origin: [f32; 3], angles: [f32; 3]) -> Self {
        Self {
            origin,
            axis: angles_to_axis(&angles),
        }
    }

    /// Transform a point from this entity's local frame into world space.
    pub fn transform_point(&self, local: [f32; 3]) -> [f32; 3] {
        let mut world = self.origin;
        for (offset, basis) in local.iter().zip(&self.axis) {
            world = vector_ma(&world, *offset, basis);
        }
        world
    }
}

impl Default for EntityTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl From<Orientation> for EntityTransform {
    fn from(orientation: Orientation) -> Self {
        Self {
            origin: orientation.origin,
            axis: orientation.axis,
        }
    }
}

impl From<EntityTransform> for Orientation {
    fn from(transform: EntityTransform) -> Self {
        Self {
            origin: transform.origin,
            axis: transform.axis,
        }
    }
}

/// Position and orient a child entity directly on a parent tag (`CG_PositionEntityOnTag`).
///
/// Computes
/// `child.origin = parent.origin + tag.origin[0]*parent.axis[0] + tag.origin[1]*parent.axis[1] + tag.origin[2]*parent.axis[2]`
/// and `child.axis = tag.axis * parent.axis`.
pub fn attach_to_tag(parent: &EntityTransform, tag: &Orientation) -> EntityTransform {
    EntityTransform {
        origin: parent.transform_point(tag.origin),
        axis: matrix_multiply(&tag.axis, &parent.axis),
    }
}

/// Position a child entity on a parent tag while applying a child-local rotation
/// (`CG_PositionRotatedEntityOnTag`).
///
/// Computes the same world-space origin as [`attach_to_tag`] and multiplies
/// `(child_local_axis * tag.axis) * parent.axis` so local yaw/pitch/roll angles
/// (such as torso twist or head look) rotate within the parent tag's coordinate frame.
pub fn attach_rotated_to_tag(
    parent: &EntityTransform,
    child_local_axis: [[f32; 3]; 3],
    tag: &Orientation,
) -> EntityTransform {
    let local_on_tag = matrix_multiply(&child_local_axis, &tag.axis);
    EntityTransform {
        origin: parent.transform_point(tag.origin),
        axis: matrix_multiply(&local_on_tag, &parent.axis),
    }
}

/// Interpolate a named tag on `parent_model` and attach a child transform to it.
///
/// Queries [`RefExport::lerp_tag`] with `(parent_model, start_frame, end_frame, frac, tag_name)`
/// and transforms the resulting tag into world space via [`attach_to_tag`]. Returns `None` if
/// the model handle is invalid or does not contain `tag_name`.
pub fn lerp_and_attach(
    renderer: &impl RefExport,
    parent_model: QHandle,
    parent: &EntityTransform,
    tag_name: &str,
    start_frame: i32,
    end_frame: i32,
    frac: f32,
) -> Option<EntityTransform> {
    let tag = renderer.lerp_tag(parent_model, start_frame, end_frame, frac, tag_name)?;
    Some(attach_to_tag(parent, &tag))
}

/// Muzzle flash submission state for an articulated player weapon.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FlashState {
    /// Suppress the weapon muzzle flash entity.
    #[default]
    Off,
    /// Attach and submit the weapon muzzle flash MD3 at `tag_flash`.
    Lit,
}

/// Registered MD3 model and `.skin` handles for a 3-part Quake III Arena character rig.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct PlayerRigAssets {
    /// Legs mesh handle (`models/players/<model>/lower.md3`).
    pub legs_model: QHandle,
    /// Torso mesh handle (`models/players/<model>/upper.md3`).
    pub torso_model: QHandle,
    /// Head mesh handle (`models/players/<model>/head.md3`).
    pub head_model: QHandle,
    /// Legs `.skin` handle (`models/players/<model>/lower_<skin>.skin`).
    pub legs_skin: QHandle,
    /// Torso `.skin` handle (`models/players/<model>/upper_<skin>.skin`).
    pub torso_skin: QHandle,
    /// Head `.skin` handle (`models/players/<model>/head_<skin>.skin`).
    pub head_skin: QHandle,
    /// Optional weapon MD3 handle attached to `tag_weapon`.
    pub weapon_model: QHandle,
    /// Optional weapon muzzle flash MD3 handle attached to `tag_flash`.
    pub flash_model: QHandle,
}

impl PlayerRigAssets {
    /// Register a player character's legs/torso/head models, `.skin` files, and optional weapon
    /// plus derived `<weapon>_flash.md3` muzzle flash (`CG_RegisterClientModelname`,
    /// `CG_RegisterWeapon`).
    ///
    /// Empty `skin_name` defaults to `"default"`. When `weapon_model_path` is `Some(path)` and
    /// non-empty, both `path` and [`flash_model_path_for`]`(path)` are registered.
    pub fn register<R: RefExport>(
        renderer: &mut R,
        model_name: &str,
        skin_name: &str,
        weapon_model_path: Option<&str>,
    ) -> Self {
        let skin = if skin_name.is_empty() {
            "default"
        } else {
            skin_name
        };

        let legs_model = register_model_with_fallback(
            renderer,
            &format!("models/players/{model_name}/lower.md3"),
            &format!("models/players/characters/{model_name}/lower.md3"),
        );
        let torso_model = register_model_with_fallback(
            renderer,
            &format!("models/players/{model_name}/upper.md3"),
            &format!("models/players/characters/{model_name}/upper.md3"),
        );
        let head_model = register_model_with_fallback(
            renderer,
            &format!("models/players/{model_name}/head.md3"),
            &format!("models/players/heads/{model_name}/{model_name}.md3"),
        );

        let legs_skin = register_skin_with_fallback(
            renderer,
            &format!("models/players/{model_name}/lower_{skin}.skin"),
            &format!("models/players/characters/{model_name}/lower_{skin}.skin"),
        );
        let torso_skin = register_skin_with_fallback(
            renderer,
            &format!("models/players/{model_name}/upper_{skin}.skin"),
            &format!("models/players/characters/{model_name}/upper_{skin}.skin"),
        );
        let head_skin = register_skin_with_fallback(
            renderer,
            &format!("models/players/{model_name}/head_{skin}.skin"),
            &format!("models/players/heads/{model_name}/head_{skin}.skin"),
        );

        let (weapon_model, flash_model) = match weapon_model_path {
            Some(path) if !path.is_empty() => {
                let weapon = renderer.register_model(path);
                let flash_path = flash_model_path_for(path);
                let flash = renderer.register_model(&flash_path);
                (weapon, flash)
            }
            _ => (QHandle::INVALID, QHandle::INVALID),
        };

        Self {
            legs_model,
            torso_model,
            head_model,
            legs_skin,
            torso_skin,
            head_skin,
            weapon_model,
            flash_model,
        }
    }

    /// Return `true` if all three body models and all three body skins registered validly.
    pub const fn is_body_complete(&self) -> bool {
        self.legs_model.is_valid()
            && self.torso_model.is_valid()
            && self.head_model.is_valid()
            && self.legs_skin.is_valid()
            && self.torso_skin.is_valid()
            && self.head_skin.is_valid()
    }

    /// Return `true` if a valid weapon model handle is registered.
    pub const fn has_weapon(&self) -> bool {
        self.weapon_model.is_valid()
    }

    /// Return `true` if a valid muzzle flash model handle is registered.
    pub const fn has_flash(&self) -> bool {
        self.flash_model.is_valid()
    }
}

/// Derive the Q3A muzzle flash MD3 path for a weapon model path (`CG_RegisterWeapon`).
///
/// Strips any file extension from the final path component and appends `"_flash.md3"`,
/// e.g. `"models/weapons2/rocketl/rocketl.md3"` becomes
/// `"models/weapons2/rocketl/rocketl_flash.md3"`.
pub fn flash_model_path_for(weapon_model_path: &str) -> String {
    let last_sep = weapon_model_path.rfind(['/', '\\']);
    let stem = match weapon_model_path.rfind('.') {
        Some(dot_idx) if last_sep.is_none_or(|sep_idx| dot_idx > sep_idx) => {
            &weapon_model_path[..dot_idx]
        }
        _ => weapon_model_path,
    };
    format!("{stem}_flash.md3")
}

/// Per-frame animation and orientation pose for an articulated Q3A player rig.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerRigPose {
    /// World-space root position of the player (`legs.origin`).
    pub origin: [f32; 3],
    /// World-space orientation basis `[forward, left, up]` for the legs (`lower.md3`).
    pub legs_axis: [[f32; 3]; 3],
    /// Local rotation applied to the torso (`upper.md3`) relative to `tag_torso`.
    pub torso_local_axis: [[f32; 3]; 3],
    /// Local rotation applied to the head (`head.md3`) relative to `tag_head`.
    pub head_local_axis: [[f32; 3]; 3],
    /// Current animation frame index for `lower.md3`.
    pub legs_frame: i32,
    /// Previous animation frame index for `lower.md3`.
    pub legs_old_frame: i32,
    /// Blend weight in `[0.0, 1.0]` from `legs_frame` back toward `legs_old_frame`.
    pub legs_backlerp: f32,
    /// Current animation frame index for `upper.md3`.
    pub torso_frame: i32,
    /// Previous animation frame index for `upper.md3`.
    pub torso_old_frame: i32,
    /// Blend weight in `[0.0, 1.0]` from `torso_frame` back toward `torso_old_frame`.
    pub torso_backlerp: f32,
    /// Whether the weapon muzzle flash should be attached and submitted on this frame.
    pub muzzle_flash: FlashState,
}

impl Default for PlayerRigPose {
    fn default() -> Self {
        Self {
            origin: [0.0; 3],
            legs_axis: AXIS_DEFAULT,
            torso_local_axis: AXIS_DEFAULT,
            head_local_axis: AXIS_DEFAULT,
            legs_frame: 0,
            legs_old_frame: 0,
            legs_backlerp: 0.0,
            torso_frame: 0,
            torso_old_frame: 0,
            torso_backlerp: 0.0,
            muzzle_flash: FlashState::Off,
        }
    }
}

/// World-space transforms computed and submitted by [`submit_player_rig`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubmittedRigTransforms {
    /// World-space transform submitted for `lower.md3`.
    pub legs: EntityTransform,
    /// World-space transform submitted for `upper.md3` attached to `tag_torso`.
    pub torso: EntityTransform,
    /// World-space transform submitted for `head.md3` attached to `tag_head`.
    pub head: EntityTransform,
    /// World-space transform submitted for the weapon attached to `tag_weapon`, if present.
    pub weapon: Option<EntityTransform>,
    /// World-space transform submitted for the muzzle flash attached to `tag_flash`, if lit.
    pub flash: Option<EntityTransform>,
}

/// Submit an articulated 3-part Q3A player rig (legs, torso, head, optional weapon, and optional
/// muzzle flash) to `renderer` (`CG_Player`, `CG_AddPlayerWeapon`).
///
/// The hierarchy chains transforms in Q3A order:
/// 1. Submits `lower.md3` at `(pose.origin, pose.legs_axis)`.
/// 2. Queries `tag_torso` on `lower.md3` using `(legs_old_frame, legs_frame, 1.0 - legs_backlerp)`,
///    applies `pose.torso_local_axis` via [`attach_rotated_to_tag`], and submits `upper.md3`.
/// 3. Queries `tag_head` on `upper.md3` using `(torso_old_frame, torso_frame, 1.0 - torso_backlerp)`,
///    applies `pose.head_local_axis` via [`attach_rotated_to_tag`], and submits `head.md3`.
/// 4. If `assets.weapon_model` is valid and `tag_weapon` resolves on `upper.md3`, attaches the
///    weapon via [`attach_to_tag`] and submits it.
/// 5. If `pose.muzzle_flash` is [`FlashState::Lit`], the weapon was attached, `assets.flash_model`
///    is valid, and `tag_flash` resolves on `assets.weapon_model`, attaches and submits the flash.
struct RigPartSpec {
    model: QHandle,
    skin: QHandle,
    lighting_origin: [f32; 3],
    transform: EntityTransform,
    frame: i32,
    old_frame: i32,
    backlerp: f32,
}

fn submit_rig_part<R: RefExport>(renderer: &mut R, part: &RigPartSpec) {
    if !part.model.is_valid() {
        return;
    }
    let ent = RefEntity {
        re_type: RefEntityType::Model,
        renderfx: RF_LIGHTING_ORIGIN,
        h_model: part.model,
        lighting_origin: part.lighting_origin,
        origin: part.transform.origin,
        oldorigin: part.transform.origin,
        axis: part.transform.axis,
        frame: part.frame,
        oldframe: part.old_frame,
        backlerp: part.backlerp,
        custom_skin: part.skin,
        ..RefEntity::default()
    };
    renderer.add_ref_entity_to_scene(&ent);
}

fn submit_rig_weapon_and_flash<R: RefExport>(
    renderer: &mut R,
    assets: &PlayerRigAssets,
    pose: &PlayerRigPose,
    torso: &EntityTransform,
    torso_frac: f32,
) -> (Option<EntityTransform>, Option<EntityTransform>) {
    let weapon = if assets.weapon_model.is_valid() {
        lerp_and_attach(
            renderer,
            assets.torso_model,
            torso,
            TAG_WEAPON,
            pose.torso_old_frame,
            pose.torso_frame,
            torso_frac,
        )
        .inspect(|weapon_transform| {
            submit_rig_part(
                renderer,
                &RigPartSpec {
                    model: assets.weapon_model,
                    skin: QHandle::INVALID,
                    lighting_origin: pose.origin,
                    transform: *weapon_transform,
                    frame: 0,
                    old_frame: 0,
                    backlerp: pose.torso_backlerp,
                },
            );
        })
    } else {
        None
    };

    let flash = match (pose.muzzle_flash, weapon) {
        (FlashState::Lit, Some(weapon_transform)) if assets.flash_model.is_valid() => {
            lerp_and_attach(
                renderer,
                assets.weapon_model,
                &weapon_transform,
                TAG_FLASH,
                0,
                0,
                1.0,
            )
            .inspect(|flash_transform| {
                submit_rig_part(
                    renderer,
                    &RigPartSpec {
                        model: assets.flash_model,
                        skin: QHandle::INVALID,
                        lighting_origin: pose.origin,
                        transform: *flash_transform,
                        frame: 0,
                        old_frame: 0,
                        backlerp: 0.0,
                    },
                );
            })
        }
        _ => None,
    };

    (weapon, flash)
}

pub fn submit_player_rig<R: RefExport>(
    renderer: &mut R,
    assets: &PlayerRigAssets,
    pose: &PlayerRigPose,
) -> SubmittedRigTransforms {
    let legs = EntityTransform::new(pose.origin, pose.legs_axis);
    submit_rig_part(
        renderer,
        &RigPartSpec {
            model: assets.legs_model,
            skin: assets.legs_skin,
            lighting_origin: pose.origin,
            transform: legs,
            frame: pose.legs_frame,
            old_frame: pose.legs_old_frame,
            backlerp: pose.legs_backlerp,
        },
    );

    let legs_frac = 1.0 - pose.legs_backlerp;
    let torso_tag = renderer
        .lerp_tag(
            assets.legs_model,
            pose.legs_old_frame,
            pose.legs_frame,
            legs_frac,
            TAG_TORSO,
        )
        .unwrap_or_default();
    let torso = attach_rotated_to_tag(&legs, pose.torso_local_axis, &torso_tag);
    submit_rig_part(
        renderer,
        &RigPartSpec {
            model: assets.torso_model,
            skin: assets.torso_skin,
            lighting_origin: pose.origin,
            transform: torso,
            frame: pose.torso_frame,
            old_frame: pose.torso_old_frame,
            backlerp: pose.torso_backlerp,
        },
    );

    let torso_frac = 1.0 - pose.torso_backlerp;
    let head_tag = renderer
        .lerp_tag(
            assets.torso_model,
            pose.torso_old_frame,
            pose.torso_frame,
            torso_frac,
            TAG_HEAD,
        )
        .unwrap_or_default();
    let head = attach_rotated_to_tag(&torso, pose.head_local_axis, &head_tag);
    submit_rig_part(
        renderer,
        &RigPartSpec {
            model: assets.head_model,
            skin: assets.head_skin,
            lighting_origin: pose.origin,
            transform: head,
            frame: 0,
            old_frame: 0,
            backlerp: 0.0,
        },
    );

    let (weapon, flash) = submit_rig_weapon_and_flash(renderer, assets, pose, &torso, torso_frac);

    SubmittedRigTransforms {
        legs,
        torso,
        head,
        weapon,
        flash,
    }
}

/// Summary of matching an [`Md3Model`]'s surfaces against a parsed `.skin` file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SkinAuditReport {
    /// Total number of surfaces in the audited MD3 model.
    pub surface_count: usize,
    /// Number of MD3 surfaces matched to a non-empty shader path in the `.skin` file.
    pub mapped_surfaces: usize,
    /// Names of MD3 surfaces that had no non-empty mapping in the `.skin` file.
    pub missing_surfaces: Vec<String>,
    /// Resolved shader paths for all mapped surfaces, in MD3 surface order.
    pub shader_names: Vec<String>,
}

impl SkinAuditReport {
    /// Return `true` when every surface in the MD3 model resolved to a non-empty shader name.
    pub const fn is_complete(&self) -> bool {
        self.missing_surfaces.is_empty() && self.mapped_surfaces == self.surface_count
    }
}

/// Audit every surface of `md3` against `skin` to verify `.skin` shader coverage
/// (`R_AddMD3Surfaces` in `code/renderergl1/tr_mesh.c`).
///
/// Surface lookup is case-insensitive and treats empty shader values as unmapped.
pub fn audit_md3_against_skin(md3: &Md3Model, skin: &Skin) -> SkinAuditReport {
    let mut mapped_surfaces = 0_usize;
    let mut missing_surfaces = Vec::new();
    let mut shader_names = Vec::with_capacity(md3.surfaces.len());

    for surface in &md3.surfaces {
        match skin.shader_for_surface(&surface.name) {
            Some(shader) if !shader.is_empty() => {
                mapped_surfaces += 1;
                shader_names.push(shader.to_owned());
            }
            _ => {
                missing_surfaces.push(surface.name.clone());
            }
        }
    }

    SkinAuditReport {
        surface_count: md3.surfaces.len(),
        mapped_surfaces,
        missing_surfaces,
        shader_names,
    }
}

/// Parse raw `.skin` file text with [`Skin::parse`] and audit `md3` against it.
pub fn audit_md3_against_skin_text(md3: &Md3Model, skin_text: &str) -> SkinAuditReport {
    let skin = Skin::parse(skin_text);
    audit_md3_against_skin(md3, &skin)
}

fn register_model_with_fallback<R: RefExport>(
    renderer: &mut R,
    primary: &str,
    fallback: &str,
) -> QHandle {
    let handle = renderer.register_model(primary);
    if handle.is_valid() {
        handle
    } else {
        renderer.register_model(fallback)
    }
}

fn register_skin_with_fallback<R: RefExport>(
    renderer: &mut R,
    primary: &str,
    fallback: &str,
) -> QHandle {
    let handle = renderer.register_skin(primary);
    if handle.is_valid() {
        handle
    } else {
        renderer.register_skin(fallback)
    }
}
