//! Rigid transforms with their time derivatives, and conversion to and from OpenXR's types.
//!
//! A [`Motion`] is a pose `parent_from_local` plus the linear velocity of its origin and its angular
//! velocity, both expressed in the parent frame: the same convention as `XrSpaceVelocity`.

use openrigcue_rigpose::math::{Pose, Quat, Vec3};
use openxr_sys as xr;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Motion {
    pub pose: Pose,
    pub linear: Vec3,
    pub angular: Vec3,
}

impl Motion {
    pub const IDENTITY: Motion = Motion { pose: Pose::IDENTITY, linear: Vec3::ZERO, angular: Vec3::ZERO };

    /// A transform that does not change over time.
    pub fn fixed(pose: Pose) -> Self {
        Motion { pose, linear: Vec3::ZERO, angular: Vec3::ZERO }
    }

    /// `self · other` with the product rule: `other` is expressed in `self`'s local frame.
    pub fn then(&self, other: &Motion) -> Motion {
        let r = self.pose.rotation;
        let offset = r.rotate(other.pose.translation);
        Motion {
            pose: self.pose.then(other.pose),
            linear: self.linear + self.angular.cross(offset) + r.rotate(other.linear),
            angular: self.angular + r.rotate(other.angular),
        }
    }

    /// The inverse transform `local_from_parent` and its derivatives (expressed in the local frame).
    pub fn inverse(&self) -> Motion {
        let inv = self.pose.rotation.conjugate();
        Motion {
            pose: self.pose.inverse(),
            linear: inv.rotate(self.angular.cross(self.pose.translation) - self.linear),
            angular: -inv.rotate(self.angular),
        }
    }

    /// The motion between two poses `h` seconds apart (finite difference): pose `a`, velocities
    /// `(b − a) / h`.
    pub fn from_poses(a: Pose, b: Pose, h: f64) -> Motion {
        let linear = (b.translation - a.translation).scale(1.0 / h);
        let angular = (b.rotation * a.rotation.conjugate()).normalized().to_rotation_vector().scale(1.0 / h);
        Motion { pose: a, linear, angular }
    }

    /// `X⁻¹ · self · X` for a fixed `x`: the same transform expressed in the frame `x` maps from.
    pub fn conjugated_by(&self, x: Pose) -> Motion {
        let x = Motion::fixed(x);
        x.inverse().then(self).then(&x)
    }

    pub fn is_identity(&self) -> bool {
        *self == Motion::IDENTITY
    }
}

pub fn pose_from_xr(p: &xr::Posef) -> Pose {
    let q = p.orientation;
    let t = p.position;
    Pose::new(
        Quat::new(f64::from(q.w), f64::from(q.x), f64::from(q.y), f64::from(q.z)).normalized(),
        Vec3::new(f64::from(t.x), f64::from(t.y), f64::from(t.z)),
    )
}

pub fn pose_to_xr(p: Pose) -> xr::Posef {
    xr::Posef { orientation: quat_to_xr(p.rotation), position: vec_to_xr(p.translation) }
}

pub fn quat_from_xr(q: &xr::Quaternionf) -> Quat {
    Quat::new(f64::from(q.w), f64::from(q.x), f64::from(q.y), f64::from(q.z)).normalized()
}

pub fn quat_to_xr(q: Quat) -> xr::Quaternionf {
    let q = q.normalized();
    xr::Quaternionf { x: q.x as f32, y: q.y as f32, z: q.z as f32, w: q.w as f32 }
}

pub fn vec_from_xr(v: &xr::Vector3f) -> Vec3 {
    Vec3::new(f64::from(v.x), f64::from(v.y), f64::from(v.z))
}

pub fn vec_to_xr(v: Vec3) -> xr::Vector3f {
    xr::Vector3f { x: v.x as f32, y: v.y as f32, z: v.z as f32 }
}
