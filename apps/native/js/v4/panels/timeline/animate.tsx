import { useEffect, useState } from "preact/hooks";
import { PopoverAnchor, ToolbarItem, token as t } from "../../src/components";
import type { HeadingRow, Intent } from "./model";

const groups = [
  { name: "Animate In", presets: [
    ["fade", "Fade", "0.50 s"], ["rise", "Rise", "0.80 s"], ["rise-words", "Rise by word", "0.90 s"],
    ["pop", "Pop", "0.50 s"], ["drop", "Spring drop", "1.00 s"], ["tumble", "Tumble", "0.70 s"],
    ["blur", "Blur in", "0.80 s"], ["tracking", "Tracking in", "1.20 s"], ["typewriter", "Typewriter", "0.05 s stagger"],
  ] },
  { name: "Loop", presets: [["wave", "Wave", "Loop"], ["pulse", "Pulse", "Loop"]] },
  { name: "Custom", presets: [["custom-stagger", "Stagger", "0.60 s"], ["custom-range", "Range selector", "Range"]] },
] as const;
const line = { display:"flex", flexDirection:"row", alignItems:"center" };
const caption = { color:t("colors.secondary"),fontSize:t("typography.minimum"),whiteSpace:"nowrap" };
const accent = t("colors.accent");
const normal = t("colors.text");
const round = t("metrics.control_radius");

export function AnimatePicker({row,send}:{row:HeadingRow;send:(intent:Intent)=>unknown}) {
  const [anchor,setAnchor] = useState<number>();
  const [tab,setTab] = useState(0);
  const [index,setIndex] = useState(0);
  const [step,setStep] = useState(-1);
  const list = groups[tab]!.presets;
  const current = list[index] ?? list[0];
  const close = () => { setAnchor(undefined); setStep(-1); };
  useEffect(() => {
    if (step < 0) return;
    const timer = setTimeout(() => setStep(step < 6 ? step + 1 : -1), 110);
    return () => clearTimeout(timer);
  },[step]);
  const apply = (preset:string) => {
    close();
    send({type:"addTextAnimator", layer:row.layer, preset});
  };
  return <>
    <ToolbarItem id={"timeline:animate:"+row.id} label="Animate Text" title="Add Text Animator"
      disabled={row.locked} aria-expanded={anchor !== undefined} aria-haspopup="dialog"
      onClick={e=>{ e.stopPropagation(); setAnchor(e.currentTarget); }}
      style={{...line,height:t("metrics.hit"),borderRadius:round,paddingLeft:t("space.md"),paddingRight:t("space.md")}}>
      <text style={{...caption,fontSize:t("typography.body")}}>Animate ›</text>
    </ToolbarItem>
    {anchor !== undefined && <PopoverAnchor id="timeline:animator-picker" label="Text animators"
      anchor={anchor} open onClose={close} focusRequest={"timeline:preset:"+list[0][0]}
      style={{display:"flex",flexDirection:"column",gap:t("space.md")}}>
      <div style={{...line,background:t("colors.field"),borderRadius:round,padding:t("space.hair")}}>
        {groups.map((group,n)=><ToolbarItem key={n} label={group.name} id={"timeline:preset-tab:"+n}
          aria-pressed={tab===n} onClick={e=>{e.stopPropagation();setTab(n);setIndex(0);setStep(-1);}}
          style={{...line,flexGrow:1,flexBasis:t("space.hair"),height:t("metrics.hit"),justifyContent:"center",
            borderRadius:t("metrics.inner_radius"),...(tab===n ? {background:t("colors.raised")} : {})}}>
          <text style={{...caption,color:tab===n ? normal : t("colors.secondary")}}>{group.name}</text>
        </ToolbarItem>)}
      </div>
      {[0,3,6].map(start=><div key={start} style={{...line,alignItems:"stretch",gap:t("space.md"),flexGrow:1,flexBasis:t("space.hair")}}>
        {[start,start+1,start+2].map(n=>{
          const item = list[n];
          const size = { flexGrow:1,flexBasis:t("space.hair") };
          if (!item) return <div key={n} role="presentation" style={size}/>;
          const [id,name] = item;
          const hot = index===n;
          const frame = hot && step>=0 ? step : 2;
          const sample = id==="rise-words" ? ["Up"," next"] : [..."Type"];
          return <ToolbarItem key={id} id={"timeline:preset:"+id} label={name} tabIndex={0}
            onPointerEnter={()=>{setIndex(n);setStep(-1);}}
            onClick={e=>{e.stopPropagation();apply(id);}}
            style={{...size,display:"flex",flexDirection:"column",alignItems:"center",justifyContent:"center",
              gap:t("space.md"),background:t("colors.field"),borderRadius:round,
              borderWidth:t("metrics.border"),borderColor:hot ? accent : t("colors.separator")}}>
            <div style={{...line,justifyContent:"center",gap:id==="tracking" ? t("space.xs"):t("space.hair")}}>
              {sample.map((letter,i)=>{
                const pending = i>=frame;
                const lift = pending && (id==="rise" || id==="rise-words" || id==="tumble" || id==="custom-stagger");
                const drop = (pending && id==="drop") || (id==="wave" && (i+frame)%3===0);
                const small = (pending && id==="pop") || (id==="pulse" && frame%2===0);
                const hidden = pending && id==="typewriter";
                return <text key={i} style={{fontSize:t(small ? "typography.minimum":"typography.title"),
                  fontWeight:t("typography.medium_weight"),color:hidden ? t("colors.field") : pending ? t(id==="blur" ? "colors.separator" : "colors.muted") : hot ? accent : normal,
                  ...(lift ? {paddingTop:t("space.lg")} : drop ? {paddingBottom:t("space.lg")}: {})}}>
                  {letter}
                </text>;
              })}
            </div>
            <text style={{...caption,color:hot ? accent:normal}}>{name}</text>
          </ToolbarItem>;
        })}
      </div>)}
      <div style={{...line,justifyContent:"space-between"}}>
        <ToolbarItem id="timeline:preview-animator" label="Preview preset" onClick={e=>{e.stopPropagation();setStep(0);}}>
          <text style={{...caption,color:accent}}>▶  Preview</text>
        </ToolbarItem>
        <text style={caption}>{(current[0]==="rise-words" ? "By word" : "By character")+"  ·  "+current[2]}</text>
      </div>
    </PopoverAnchor>}
  </>;
}
