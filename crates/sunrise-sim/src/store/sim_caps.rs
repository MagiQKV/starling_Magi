use super::riding_authority::Side;
use mod_api::EntityTypeKey;
use sunrise_core::geometry::Vec3;
use sunrise_core::mth::wrap_degrees_f64;
use sunrise_core::position::BlockPos;
use sunrise_items::items::ItemStack;

mod sealed {
    pub trait Sealed {}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerSide;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientSide;

impl sealed::Sealed for ServerSide {}
impl sealed::Sealed for ClientSide {}

#[derive(Debug)]
pub enum Never {}

pub trait WorldRead {
    fn is_loaded(&self, pos: BlockPos) -> bool;
    fn block_state_id(&self, pos: BlockPos) -> u32;
    fn within_world_border(&self, pos: Vec3) -> bool;
    fn min_build_height(&self) -> i32;
    fn max_build_height(&self) -> i32;
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Interp {
    pub target_pos: Vec3,
    pub target_yaw: f32,
    pub target_pitch: f32,
    pub steps: u16,
    pub head_steps: u16,
    pub target_head_yaw: f32,
}

impl Interp {
    pub const fn is_interpolating(&self) -> bool {
        self.steps > 0
    }

    pub fn cancel(&mut self) {
        self.steps = 0;
        self.head_steps = 0;
    }

    pub fn set_target(&mut self, pos: Vec3, yaw: f32, pitch: f32, steps: u16) {
        self.target_pos = pos;
        self.target_yaw = yaw;
        self.target_pitch = pitch;
        self.steps = steps;
    }

    pub fn step(&mut self, cur_pos: Vec3, cur_yaw: f32, cur_pitch: f32) -> (Vec3, f32, f32) {
        if self.steps == 0 {
            return (cur_pos, cur_yaw, cur_pitch);
        }
        let inv = 1.0 / f64::from(self.steps);
        let next_pos = Vec3::new(
            cur_pos.x + (self.target_pos.x - cur_pos.x) * inv,
            cur_pos.y + (self.target_pos.y - cur_pos.y) * inv,
            cur_pos.z + (self.target_pos.z - cur_pos.z) * inv,
        );
        let inv_f = 1.0 / f32::from(self.steps);
        let next_yaw = cur_yaw + wrap_degrees(self.target_yaw - cur_yaw) * inv_f;
        let next_pitch = cur_pitch + (self.target_pitch - cur_pitch) * inv_f;
        self.steps -= 1;
        (next_pos, next_yaw, next_pitch)
    }

    pub fn set_head_target(&mut self, head_yaw: f32, steps: u16) {
        self.target_head_yaw = head_yaw;
        self.head_steps = steps;
    }

    /// Vanilla `LivingEntity.lerpHeadRotationStep`: one wrapped step toward the head target.
    pub fn step_head(&mut self, cur_head_yaw: f32) -> f32 {
        if self.head_steps == 0 {
            return cur_head_yaw;
        }
        let from = f64::from(cur_head_yaw);
        let a = 1.0 / f64::from(self.head_steps);
        let next = from + a * wrap_degrees_f64(f64::from(self.target_head_yaw) - from);
        self.head_steps -= 1;
        next as f32
    }
}

fn wrap_degrees(deg: f32) -> f32 {
    let mut d = deg % 360.0;
    if d >= 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    d
}

pub trait LocalFx {
    fn particle(&mut self, particle_id: u32, pos: Vec3, vel: Vec3);
    fn sound(&mut self, sound_id: u32, pos: Vec3, volume: f32, pitch: f32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RetireReason {
    Discarded,
    Killed,
    Unloaded,
}

pub trait Retire {
    fn retire(&mut self, reason: RetireReason);
    fn is_retired(&self) -> bool;
}

pub trait ServerOutcomes {
    fn set_block_state(&mut self, pos: BlockPos, state_id: u32) -> bool;
    fn explode(&mut self, pos: Vec3, radius: f32, causes_fire: bool);
    fn spawn_entity(&mut self, kind: EntityTypeKey, pos: Vec3, vel: Vec3);
    fn drop_item(&mut self, stack: ItemStack, pos: Vec3);
    fn deal_damage(&mut self, target_id: u32, damage_type: u32, amount: f32) -> bool;
}

impl ServerOutcomes for Never {
    fn set_block_state(&mut self, _pos: BlockPos, _state_id: u32) -> bool {
        match *self {}
    }

    fn explode(&mut self, _pos: Vec3, _radius: f32, _causes_fire: bool) {
        match *self {}
    }

    fn spawn_entity(&mut self, _kind: EntityTypeKey, _pos: Vec3, _vel: Vec3) {
        match *self {}
    }

    fn drop_item(&mut self, _stack: ItemStack, _pos: Vec3) {
        match *self {}
    }

    fn deal_damage(&mut self, _target_id: u32, _damage_type: u32, _amount: f32) -> bool {
        match *self {}
    }
}

pub trait SideCap: sealed::Sealed {
    const SIDE: Side;
    type Server<'a>: ?Sized + ServerOutcomes + 'a;
}

pub use SideCap as SideCaps;

impl SideCap for ServerSide {
    const SIDE: Side = Side::Server;
    type Server<'a> = dyn ServerOutcomes + 'a;
}

impl SideCap for ClientSide {
    const SIDE: Side = Side::Client;
    type Server<'a> = Never;
}

pub struct TurnCx<'a, S: SideCap> {
    pub world: &'a dyn WorldRead,
    pub interp: Option<&'a mut Interp>,
    pub fx: &'a mut dyn LocalFx,
    pub retire: &'a mut dyn Retire,
    server: Option<&'a mut S::Server<'a>>,
}

pub type SharedSim<'a, S> = TurnCx<'a, S>;

impl<'a, S: SideCap> TurnCx<'a, S> {
    pub const fn side(&self) -> Side {
        S::SIDE
    }

    pub const fn is_server(&self) -> bool {
        matches!(S::SIDE, Side::Server)
    }

    pub const fn is_client(&self) -> bool {
        matches!(S::SIDE, Side::Client)
    }

    pub fn is_retired(&self) -> bool {
        self.retire.is_retired()
    }

    pub fn server(&mut self) -> Option<&mut S::Server<'a>> {
        match &mut self.server {
            Some(srv) => Some(&mut **srv),
            None => None,
        }
    }
}

impl<'a> TurnCx<'a, ServerSide> {
    pub fn server_side(
        world: &'a dyn WorldRead,
        fx: &'a mut dyn LocalFx,
        retire: &'a mut dyn Retire,
        server: &'a mut (dyn ServerOutcomes + 'a),
    ) -> Self {
        Self {
            world,
            interp: None,
            fx,
            retire,
            server: Some(server),
        }
    }

    pub fn outcomes(&mut self) -> &mut (dyn ServerOutcomes + 'a) {
        match &mut self.server {
            Some(srv) => &mut **srv,
            None => unreachable!("ServerSide TurnCx always holds ServerOutcomes"),
        }
    }
}

impl<'a> TurnCx<'a, ClientSide> {
    pub fn client_side(
        world: &'a dyn WorldRead,
        interp: Option<&'a mut Interp>,
        fx: &'a mut dyn LocalFx,
        retire: &'a mut dyn Retire,
    ) -> Self {
        Self {
            world,
            interp,
            fx,
            retire,
            server: None,
        }
    }
}
