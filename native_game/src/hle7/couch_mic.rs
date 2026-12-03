// Protocol reference: DS-Kart-Recompiled by alontube (MIT).
// See LICENSES/DS-Kart-Recompiled-MIT.txt and docs/COUCH-CREDITS.md.
//! MKDS_COUCH_V13: DS microphone sampling, no physical capture. SELECT = blow.
//! PXI commands/format from DS-Kart-Recompiled/runtime/ds.c and microfono.c.
use crate::{ds_mem::Bus,rt::Mem};
pub(super) struct Mic { cmd:u32, args:[u32;8], buf:u32,size:u32,period:u64,kind:u32,repeat:bool,pos:u32,last:u64,active:bool,seed:u32,low:i32 }
impl Default for Mic {fn default()->Self {Self{cmd:0,args:[0;8],buf:0,size:0,period:0,kind:0,repeat:false,pos:0,last:0,active:false,seed:0x9e3779b9,low:0}}}
impl Mic {
    pub(super) fn receive(&mut self,hw:&mut Bus,d:u32)->Option<u32>{
        if d&0x0200_0000!=0 {self.cmd=(d>>8)&255;self.args=[0;8];self.args[0]=d&255;}
        else{self.args[((d>>16)&7) as usize]=d&65535;}
        if d&0x0100_0000==0 {return None;}
        let mut result=0;
        match self.cmd {
            0x41=>{
                let a=(self.args[1]<<16)|self.args[2];let n=(self.args[3]<<16)|self.args[4];let p=(self.args[5]<<16)|self.args[6];let kind=self.args[0]&15;
                if p>=100 && n>0 && n<=262144 && a>=0x0200_0000 && a.checked_add(n).is_some_and(|e|e<=0x0280_0000) && (a&0x003f_ffff)+n<=0x0040_0000 && (kind&1==0 || (a|n)&1==0) {
                    self.buf=a;self.size=n;self.period=u64::from(p);self.kind=kind;self.repeat=self.args[0]&16!=0;self.pos=0;self.last=hw.cycles;self.active=true;self.low=0;
                    eprintln!("[couch-mic] sampling enabled; hold SELECT to blow (buffer={a:08x}, size={n}, period={p})");
                }else{result=2;}
            }
            0x42=>{self.active=false;self.low=0;}
            _=>{eprintln!("[couch-mic] command {:02x} acknowledged without sampling change",self.cmd);}
        }
        Some(0x0300_0000|((self.cmd|128)<<8)|result)
    }
    pub(super) fn tick(&mut self,hw:&mut Bus)->u32 {
        if !self.active{return 0;}
        let width=if self.kind&1!=0{2}else{1};
        let due=hw.cycles.saturating_sub(self.last)/self.period;
        if due==0{return 0;}
        self.last=self.last.saturating_add(due*self.period);
        let n=due.min(u64::from(self.size/width)).min(4096);
        let blowing=hw.r16(0x0400_0130)&4==0;
        let mut completed=0;
        for _ in 0..n {
            let s=if blowing {
                self.seed^=self.seed<<13;self.seed^=self.seed>>17;self.seed^=self.seed<<5;
                self.low=self.low*95/100+((self.seed%2001) as i32-1000)*9;
                (self.low*8).clamp(-32767,32767)
            }else{self.low=0;0};
            let a=self.buf+self.pos;let signed=self.kind&2!=0;
            if width==2 {let v=if signed{s}else{s+32768};hw.w16(a,(v as u16)&0xfff0);}
            else {let b=(s>>8).max(-127);hw.w8(a,(if signed{b}else{b+128}) as u8);}
            hw.w32(0x027f_ff90,a);self.pos+=width;
            if self.pos>=self.size {completed+=1;if self.repeat{self.pos=0;}else{self.active=false;break;}}
        }
        completed
    }
}
