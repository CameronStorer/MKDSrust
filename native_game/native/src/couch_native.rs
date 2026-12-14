//! Native couch mode, single window. Record first successful guest join for later automatic replay.
use std::{path::PathBuf,sync::atomic::{AtomicBool,AtomicUsize,Ordering}};
use crate::script::{Script,Snapshot};
static ACTIVE:AtomicBool=AtomicBool::new(false);
pub fn enabled()->bool {std::env::var("MKDS_COUCH_NATIVE").as_deref()==Ok("1")}
pub fn active()->bool {ACTIVE.load(Ordering::Acquire)}
// MKDS_COUCH_V11: the shared map can be disabled without changing the saved solo settings.
pub fn shared_map()->bool { active() && std::env::var("MKDS_COUCH_SHARED_MAP").as_deref()!=Ok("0") }
pub fn set_active(value:bool){ACTIVE.store(value,Ordering::Release);}
// MKDS_COUCH_V10
static PLAYERS:AtomicUsize=AtomicUsize::new(0);
static EXIT:AtomicBool=AtomicBool::new(false);
pub fn players()->usize { PLAYERS.load(Ordering::Acquire) }
/// Set when the graphics adapter has no compute shaders: split screen cannot be drawn there,
/// so the game stays one player (it used to close when the extra players started).
static NO_COMPUTE:AtomicBool=AtomicBool::new(false);
pub fn set_no_compute(){
    if !NO_COMPUTE.swap(true,Ordering::AcqRel) && enabled() {
        eprintln!("[couch] this graphics adapter cannot draw split screen (no GPU compute); playing one player");
    }
}
pub fn selecting()->bool { enabled() && !NO_COMPUTE.load(Ordering::Acquire) && !exit_requested() && players()==0 && recomp::hle7::couch_parent_open() }
pub fn choose_players(n:usize) { if (2..=4).contains(&n) { recomp::hle7::couch_set_count(n); PLAYERS.store(n,Ordering::Release); } }
pub fn request_exit(){EXIT.store(true,Ordering::Release);}
pub fn exit_requested()->bool{EXIT.load(Ordering::Acquire)}
pub fn reset_choice(){PLAYERS.store(0,Ordering::Release);recomp::hle7::couch_set_count(0);}
pub fn finish_exit(){reset_choice();EXIT.store(false,Ordering::Release);}
// MKDS_COUCH_V13: use the learned coordinates, but wait for actual scene/WM events,
// not the 19-second idle prefix of a recorded trace. Other traces retain legacy replay.
struct FastJoin { first:(u8,u8), second:(u8,u8), title_since:Option<u64>, found_since:Option<u64>, next:u64, hold_until:u64, touch:Option<(u8,u8)> }
/// Frames the built-in join may take before the guest's controller is handed back (plus the 900-frame grace).
const DEFAULT_JOIN_FRAMES: u64 = 2700;
impl FastJoin {
    /// The USA game's touch targets: Multiplayer on the main menu, then the first group in the join list.
    fn usa()->Self { Self{first:(130,70),second:(128,23),title_since:None,found_since:None,next:0,hold_until:0,touch:None} }
    fn parse(text:&str)->Option<Self>{
        if std::env::var("MKDS_COUCH_LEGACY_JOIN").as_deref()==Ok("1"){return None;}
        let mut rows=Vec::new();
        for l in text.lines().skip(1){
            if l.trim().is_empty(){continue;}
            let p:Vec<_>=l.trim().split(',').collect(); if p.len()!=4 || p[1].trim().parse::<u16>().ok()?!=0{return None;}
            let frame=p[0].trim().parse::<u64>().ok()?;
            let touch=if p[2].is_empty() && p[3].is_empty(){None}else{Some((p[2].trim().parse::<u8>().ok()?,p[3].trim().parse::<u8>().ok()?))};
            rows.push((frame,touch));
        }
        if rows.len()<4 || rows.windows(2).any(|p|p[0].0>=p[1].0) || rows[1].1.is_some() || rows[3..].iter().any(|r|r.1.is_some()){return None;}
        Some(Self{first:rows[0].1?,second:rows[2].1?,title_since:None,found_since:None,next:0,hold_until:0,touch:None})
    }
    fn sample(&mut self,frame:u64,scene:crate::arrange::Scene)->Option<(u8,u8)>{
        use crate::arrange::Scene;
        let stage=recomp::hle7::couch_scan_stage();
        if stage>=3 {self.touch=None;return None;}
        if frame<self.hold_until {return self.touch;}
        self.touch=None;
        if stage==0 {
            if scene!=Scene::Title{self.title_since=None;return None;}
            let since=*self.title_since.get_or_insert(frame);
            if frame>=180 && frame>=since+45 && frame>=self.next {
                self.touch=Some(self.first);self.hold_until=frame+7;self.next=frame+150;
                eprintln!("[couch-join] multiplayer tap frame={frame}");
            }
        } else if stage==2 {
            let since=*self.found_since.get_or_insert(frame);
            if frame>=since+45 && frame>=self.next {
                self.touch=Some(self.second);self.hold_until=frame+7;self.next=frame+120;
                eprintln!("[couch-join] session tap frame={frame}");
            }
        }
        self.touch
    }
}
pub struct JoinAssistant {
    path:Option<PathBuf>, replay:Option<Script>, end:u64, events:Vec<Snapshot>,
    done:bool, can_learn:bool, replaying:bool, release_guard:bool, fast:Option<FastJoin>,
}
impl JoinAssistant {
    pub fn new(slot:usize)->Self {
        let path=if slot!=0 && enabled() {std::env::var_os("MKDS_COUCH_DATA").map(PathBuf::from).map(|p|p.join(format!("join-J{}.csv",slot+1)))}else{None};
        let mut out=Self{done:path.is_none(),path,replay:None,end:0,events:Vec::new(),can_learn:true,replaying:false,release_guard:false,fast:None};
        if let Some(p)=&out.path {
            if std::env::var("MKDS_COUCH_RELEARN").as_deref()!=Ok("1") {
                // Prefer this player's known-good trace, then the original J2 trace.
                // A malformed or empty trace is not a reason to skip a working fallback.
                let mut candidates=vec![p.clone()];
                for n in 2..=4 {let q=p.with_file_name(format!("join-J{n}.csv"));if !candidates.contains(&q){candidates.push(q);}}
                for q in candidates {
                    let Ok(text)=std::fs::read_to_string(&q) else {continue;};
                    let Ok(script)=Script::parse(&text) else {continue;};
                    let end=text.lines().filter_map(|l|l.split(',').next()?.trim().parse::<u64>().ok()).max().unwrap_or(0);
                    if end>0 {out.fast=FastJoin::parse(&text);out.replay=Some(script);out.end=end;out.replaying=true;eprintln!("[couch] J{} automatic multiplayer/session join from {}",slot+1,q.display());break;}
                }
            }
            if out.replay.is_none(){
                // No learned join yet: the USA game's own touch targets (Multiplayer on the main menu, which also
                // passes the title screen; then the first group in the list). A guest that has not joined within a
                // minute gets its controller back for a manual join, which is then remembered.
                out.fast=Some(FastJoin::usa());out.end=DEFAULT_JOIN_FRAMES;out.replaying=true;
                eprintln!("[couch] J{} automatic join (built-in targets); a manual join is learned if it fails",slot+1);
            }
        }
        out
    }
    pub fn replaying(&self)->bool {self.replaying}
    pub fn sample(&mut self,frame:u64,raw:(u16,Option<(u8,u8)>),scene:crate::arrange::Scene)->(u16,Option<(u8,u8)>) {
        self.replaying=false;
        if self.release_guard {
            self.replaying=true;
            if raw==(0,None) {self.release_guard=false;}
            return (0,None);
        }
        if self.done{return raw;}
        if recomp::hle7::couch_guest_joined() {
            if self.replay.is_none() && self.can_learn && !self.events.is_empty() {
                if self.events.last().is_some_and(|e|e.frame==frame){self.events.pop();}
                self.events.push(Snapshot{frame,buttons:0,touch:None});
                let mut text=String::from("frame,buttons,x,y\n");
                for e in &self.events {
                    let (x,y)=e.touch.map_or((String::new(),String::new()),|(x,y)|(x.to_string(),y.to_string()));
                    text.push_str(&format!("{},{},{},{}\n",e.frame,e.buttons,x,y));
                }
                if let Some(p)=&self.path { let tmp=p.with_extension("tmp"); if std::fs::write(&tmp,text).and_then(|_|std::fs::rename(&tmp,p)).is_ok(){eprintln!("[couch] successful guest join learned: {}",p.display());} }
            }
            eprintln!("[couch] automatic/learned guest join complete; controller released");
            self.done=true;self.replay=None;self.release_guard=true;self.replaying=true;return (0,None);
        }
        // While replay is running, physical pad/touch input must not cancel it or
        // choose the wrong menu. A genuine timeout still leaves a manual recovery.
        if (self.replay.is_some() || self.fast.is_some()) && frame>self.end.saturating_add(900) {
            eprintln!("[couch] automatic join timed out; manual guest input enabled");
            self.replay=None;self.fast=None;self.can_learn=self.path.is_some();self.done=self.path.is_none();self.release_guard=true;self.replaying=true;
            return (0,None);
        }
        if let Some(fast)=self.fast.as_mut(){self.replaying=true;return (0,fast.sample(frame,scene));}
        if let Some(script)=self.replay.as_mut(){let s=script.at(frame);self.replaying=true;return (s.buttons,s.touch);}
        if self.can_learn && self.events.len()<10000 && self.events.last().map_or(raw!=(0,None),|e|(e.buttons,e.touch)!=raw) {
            if self.events.last().is_some_and(|e|e.frame==frame){self.events.pop();}
            self.events.push(Snapshot{frame,buttons:raw.0,touch:raw.1});
        }
        raw
    }
}
