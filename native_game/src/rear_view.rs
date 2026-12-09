//! Experimental AMCE rev0 chase-camera orbit. No physics or network state is changed.
//! Guest camera update and draw calls temporarily see the reversed camera pose;
//! the original tracking position/target are restored after each call.
use crate::ds_mem::Bus;
use crate::region::a;

pub(crate) const UPDATE: u32 = 0x0206_2464;
pub(crate) const DRAW: u32 = 0x0206_2284;
pub(crate) const MATRIX: u32 = 0x0207_6cd0;
const CHASE_RETURN: u32 = 0x0206_25e4;
const CHASE_PTR: u32 = 0x0217_aa68;
const ACTIVE_PTR: u32 = 0x0217_aa4c;
const RACE_INFO: u32 = 0x0217_59a0;
const RACERS: u32 = 0x0217_acf8;
const RACER_COUNT: u32 = 0x0217_acf4;
const RACE_MANAGER: u32 = 0x0217_55fc;
const RACE_TIMERS: u32 = 0x0217_aa34;
const SCENE: u32 = 0x0216_53ba;
const Y: u16 = 1 << 11;
const OFFSETS: [u32; 6] = [0x18, 0x20, 0x24, 0x2c, 0xc0, 0xc8];

fn index(a: u32, n: usize, len: usize) -> Option<usize> {
    let i = a.checked_sub(0x0200_0000)? as usize;
    if i.checked_add(n)? <= len { Some(i) } else { None }
}
fn word(hw: &Bus, a: u32) -> Option<u32> {
    let i = index(a,4,hw.main.len())?;
    Some(u32::from_le_bytes(hw.main[i..i+4].try_into().ok()?))
}
fn pointer(hw: &Bus, a: u32, size: usize) -> Option<u32> {
    let p = word(hw,a)?;
    if p & 3 != 0 {return None;}
    index(p,size,hw.main.len())?;
    Some(p)
}
fn write(hw: &mut Bus, a: u32, v: i32) {
    if let Some(i)=index(a,4,hw.main.len()) {hw.main[i..i+4].copy_from_slice(&v.to_le_bytes());}
}
fn race(hw: &Bus) -> bool {
    let Some(i)=index(a(SCENE),2,hw.main.len()) else{return false;};
    if u16::from_le_bytes([hw.main[i],hw.main[i+1]]) != 2 {return false;}
    let Some(manager)=pointer(hw,a(RACE_MANAGER),0x18) else{return false;};
    let Some(timer)=pointer(hw,a(RACE_TIMERS),12) else{return false;};
    word(hw,manager+0x14)==Some(0) && word(hw,timer+8).is_some_and(|t|t!=0)
}
fn reflected(pivot:i32, value:i32)->Option<i32> {
    i32::try_from(2*i64::from(pivot)-i64::from(value)).ok()
}
fn orbit(before:[i32;6], x:i32,z:i32)->Option<[i32;6]> {
    // Rotate both the eye and the look-at target, not just the viewing vector.
    // Both keep their original height. Also rotate the horizontal up-vector components.
    let after=[reflected(x,before[0])?,reflected(z,before[1])?,
        reflected(x,before[2])?,reflected(z,before[3])?,
        before[4].checked_neg()?,before[5].checked_neg()?];
    Some(after)
}
#[derive(Clone,Copy)]
struct Pose {cam:u32,before:[i32;6],after:[i32;6]}
impl Pose {
    fn from_chase(hw:&Bus,cam:u32)->Option<Self> {
        if pointer(hw,a(CHASE_PTR),0x250)?!=cam {return None;}
        let info=pointer(hw,a(RACE_INFO),0x64)?;
        let id=*hw.main.get(index(info+0x62,1,hw.main.len())?)? as u32;
        let count=word(hw,a(RACER_COUNT))?;
        if !(1..=8).contains(&count)||id>=count{return None;}
        let base=pointer(hw,a(RACERS),(count*0x5a8) as usize)?;
        let kart=base+id*0x5a8;
        let x=word(hw,kart+0x80)? as i32;
        let z=word(hw,kart+0x88)? as i32;
        let mut before=[0i32;6];
        for (i,&off) in OFFSETS.iter().enumerate(){before[i]=word(hw,cam+off)? as i32;}
        // Fail closed on implausible camera data or degenerate horizontal view.
        if (i64::from(before[2])-i64::from(before[0])).abs()<16 &&
           (i64::from(before[3])-i64::from(before[1])).abs()<16 {return None;}
        for (i,pivot) in [(0,x),(1,z),(2,x),(3,z)]{
            if (i64::from(before[i])-i64::from(pivot)).abs()>0x0400_0000 {return None;}
        }
        Some(Self{cam,before,after:orbit(before,x,z)?})
    }
    fn still_chase(self,hw:&Bus)->bool{pointer(hw,a(CHASE_PTR),0x250)==Some(self.cam)}
    fn apply(self,hw:&mut Bus)->bool {
        if !self.still_chase(hw) || !OFFSETS.iter().enumerate().all(|(i,&o)|word(hw,self.cam+o)==Some(self.before[i] as u32)){return false;}
        for (i,&o) in OFFSETS.iter().enumerate(){write(hw,self.cam+o,self.after[i]);}
        true
    }
    fn restore(self,hw:&mut Bus){
        if !self.still_chase(hw){return;}
        // Only undo our own writes; never overwrite a guest change or stale allocation.
        for (i,&o) in OFFSETS.iter().enumerate(){
            if word(hw,self.cam+o)==Some(self.after[i] as u32){write(hw,self.cam+o,self.before[i]);}
        }
    }
}

/// One state per Machine (one DS instance), not process-global.
#[derive(Default)]
pub struct RearView {enabled:bool,held:bool,updating:bool,pose:Option<Pose>,draw_applied:bool,logged:bool,visibility_view:u32,visibility_logged:bool}
impl RearView {
    pub fn set_enabled(&mut self,enabled:bool){self.enabled=enabled;if !enabled {self.held=false;}}
    pub(crate) fn input(&mut self,hw:&Bus,buttons:u16)->u16 {
        let active=self.enabled&&race(hw);
        self.held=active&&buttons&Y!=0;
        if active {buttons&!Y}else{buttons}
    }
    pub(crate) fn begin_update(&mut self,hw:&Bus){
        self.pose=None;self.updating=self.enabled&&self.held&&race(hw);
    }
    pub(crate) fn matrix(&mut self,hw:&mut Bus,cam:u32,ret:u32){
        // Only the normal, locally controlled chase camera call site; not replay/cutscene cameras.
        if !self.updating||ret!=CHASE_RETURN||self.pose.is_some()||!self.held{return;}
        if let Some(p)=Pose::from_chase(hw,cam){if p.apply(hw){
            self.pose=Some(p);
            if !self.logged{eprintln!("[couch-rear] chase camera orbit active (Y)");self.logged=true;}
        }}
    }
    pub(crate) fn end_update(&mut self,hw:&mut Bus,normal:bool){
        self.updating=false;
        if let Some(p)=self.pose{p.restore(hw);}
        if !normal{self.pose=None;}
    }
    pub(crate) fn begin_draw(&mut self,hw:&mut Bus){
        self.draw_applied=false;
        if !race(hw){self.pose=None;return;}
        if let Some(p)=self.pose{
            if pointer(hw,a(ACTIVE_PTR),0x250)==Some(p.cam){self.draw_applied=p.apply(hw);}
        }
    }
    pub(crate) fn end_draw(&mut self,hw:&mut Bus){
        if self.draw_applied{if let Some(p)=self.pose{p.restore(hw);}}
        self.draw_applied=false;
        self.pose=None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn orbit_is_involutive(){
        let p=[100,200,80,150,0,3];let a=orbit(p,100,180).unwrap();
        assert_eq!(a,[100,160,120,210,0,-3]);assert_eq!(orbit(a,100,180),Some(p));
    }
    #[test] fn rejects_overflow(){assert!(orbit([i32::MIN,0,0,0,0,0],i32::MAX,0).is_none());}
}

// MKDS_COUCH_V15_VISIBILITY: widen the game's four camera-space side planes,
// not the rendered camera, near/far planes, collision, or distance thresholds.
// AMCE rev0: 020D4A20 constructs local normals; 020D4F94 transforms them.
// 02086A04 tests the two transformed horizontal normals for each rival kart.
pub(crate) const VISIBILITY_TRANSFORM: u32 = 0x020d_4f94;
const VISIBILITY_RETURN: u32 = 0x0206_2618;
const SIDE_NORMALS: u32 = 0x0217_b550;

fn wide_normal(n:[i32;3], horizontal:bool, factor:f64)->Option<[i32;3]> {
    // Normals are unit vectors in FX32 (4096 = 1). Validate the expected
    // axis-aligned local planes before touching memory. Mirrored signs survive.
    let (a,b)=if horizontal {(0,1)} else {(1,0)};
    if n[b].abs_diff(0)>8 || n[a].abs_diff(0)<16 || n[2].abs_diff(0)<16 {return None;}
    let v=n.map(f64::from);
    let original=(v[0]*v[0]+v[1]*v[1]+v[2]*v[2]).sqrt();
    if !(3800.0..=4400.0).contains(&original) || !(1.0..=8.0).contains(&factor) {return None;}
    if factor==1.0 {return Some(n);}
    let z=v[2]*factor;
    let scale=4096.0/(v[0]*v[0]+v[1]*v[1]+z*z).sqrt();
    Some([(v[0]*scale).round() as i32,(v[1]*scale).round() as i32,(z*scale).round() as i32])
}

pub(crate) struct VisibilityPlanes {before:[i32;12],after:[i32;12]}
impl VisibilityPlanes {
    fn prepare(hw:&Bus,zoom:u32,margin:u32)->Option<Self> {
        if !(40..=100).contains(&zoom)||margin>256{return None;}
        let vertical=100.0/f64::from(zoom);
        let horizontal=vertical*f64::from(256+2*margin)/256.0;
        if horizontal==1.0&&vertical==1.0{return None;}
        let mut before=[0i32;12];
        let mut after=[0i32;12];
        for (i,v) in before.iter_mut().enumerate(){*v=word(hw,a(SIDE_NORMALS)+i as u32*4)? as i32;}
        for plane in 0..4 {
            let i=plane*3;
            let n=[before[i],before[i+1],before[i+2]];
            let expanded=wide_normal(n,plane<2,if plane<2{horizontal}else{vertical})?;
            after[i..i+3].copy_from_slice(&expanded);
        }
        Some(Self{before,after})
    }
    fn apply(&self,hw:&mut Bus){
        for (i,&v) in self.after.iter().enumerate(){write(hw,a(SIDE_NORMALS)+i as u32*4,v);}
    }
    pub(crate) fn restore(self,hw:&mut Bus){
        // The transform wrote its separate world-space normals; leave those
        // intact and restore only the original local normals. No cumulative widening.
        for (i,&v) in self.before.iter().enumerate(){
            let a=a(SIDE_NORMALS)+i as u32*4;
            if word(hw,a)==Some(self.after[i] as u32){write(hw,a,v);}
        }
    }
}

impl RearView {
    /// Per-instance input, packed from the actual GPU renderer's zoom and margin.
    pub fn set_visibility(&mut self,enabled:bool,view:u32){
        self.visibility_view=if enabled {view}else{0};
    }
    pub(crate) fn visibility_planes(&mut self,hw:&mut Bus,ret:u32)->Option<VisibilityPlanes>{
        // Only the race update call; never modify menu/demo camera planes.
        if ret!=VISIBILITY_RETURN || self.visibility_view==0{return None;}
        let zoom=self.visibility_view&0xff;
        let margin=self.visibility_view>>8;
        let planes=VisibilityPlanes::prepare(hw,zoom,margin)?;
        planes.apply(hw);
        if !self.visibility_logged{
            eprintln!("[couch-visibility] widened side planes: zoom={zoom}% margin={margin} DS pixels");
            self.visibility_logged=true;
        }
        Some(planes)
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;
    #[test] fn widening_preserves_sign_and_unit_length(){
        for n in [[3277,0,2458],[-3277,0,2458],[-3277,0,-2458],[0,-3277,2458]] {
            let horizontal=n[1]==0;
            let a=wide_normal(n,horizontal,3.0).unwrap();
            let axis=if horizontal{0}else{1};
            assert_eq!(a[axis].signum(),n[axis].signum());
            assert_eq!(a[2].signum(),n[2].signum());
            let ratio=(f64::from(a[2])/f64::from(a[axis]))/(f64::from(n[2])/f64::from(n[axis]));
            assert!((ratio-3.0).abs()<0.01);
            let len=a.iter().map(|&v|f64::from(v).powi(2)).sum::<f64>().sqrt();
            assert!((len-4096.0).abs()<2.0);
            assert_eq!(wide_normal(n,horizontal,1.0),Some(n));
        }
    }
    #[test] fn invalid_planes_are_rejected(){
        assert_eq!(wide_normal([0,0,0],true,2.0),None);
        assert_eq!(wide_normal([2000,2000,2000],true,2.0),None);
        assert_eq!(wide_normal([3277,0,2458],true,9.0),None);
    }
}
