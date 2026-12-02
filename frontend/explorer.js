"use strict";
const byId = id => document.getElementById(id);
const make = (tag, text) => {
  const element = document.createElement(tag);
  if (text !== undefined) element.textContent = text;
  return element;
};
let token = "", cursor = null, selected = null, request = null;
let term = "";
function reset() {
  request?.abort();
  token = ""; term = ""; cursor = null;
  byId("text").value = ""; byId("more").hidden = true;
  byId("entities").replaceChildren(); byId("freshness").replaceChildren();
  clearSelection();
  byId("explore").reset(); byId("target-label").hidden=true;
  byId("workspace").hidden = true; byId("disconnect").hidden = true;
  byId("token").value = "";
  byId("status").textContent = "Connect to search the graph.";
}
function clearSelection() {
  selected=null;
  for (const id of ["results","properties"]) byId(id).replaceChildren();
  byId("title").textContent = "Entity details"; byId("identity").textContent = "";
  byId("diagram").querySelector("canvas").width=0;
  byId("diagram-caption").textContent="";
  byId("diagram").hidden = true; byId("explore").hidden = true;
}
async function run(query, render) {
  request?.abort();
  request = new AbortController();
  const signal = request.signal;
  byId("status").textContent = "Querying…";
  try {
    const response = await fetch("/v1/graph/query", {method:"POST", cache:"no-store",
      headers:{Authorization:"Bearer "+token, "Content-Type":"application/json"},body:JSON.stringify(query),signal});
    if (signal.aborted) return;
    if (!response.ok) {
      if ([401,403,503].includes(response.status)) {
        reset();
        byId("status").textContent="Query returned HTTP "+response.status+".";
        return;
      }
      if (response.status===404) {
        clearSelection(); byId("entities").replaceChildren(); byId("freshness").replaceChildren();
        byId("more").hidden=true; cursor=null;
      }
      throw Error("Query returned HTTP "+response.status+".");
    }
    const data = await response.json();
    if (signal.aborted) return;
    byId("freshness").replaceChildren(...data.freshness.map(w=>make("li",
      w.scope+" / "+w.partition+" · revision "+w.version+" · "+w.occurred_at)));
    render(data);
    byId("status").textContent = data.matches.length+" results · "+data.expanded_edges+
      " edges examined"+(data.truncated?" · partial results":"");
  } catch (error) {
    if (!signal.aborted) byId("status").textContent = error.message;
  }
}
function select(id) {
  clearSelection();
  run({op:"lookup",start:id},data=>{
    if (data.matches.length) showEntity(data.matches[0].node);
  });
}
function showEntity(node) {
  selected = node; byId("title").textContent=node.label;
  byId("identity").textContent=node.kind+" / "+node.id;
  const details=byId("properties"); details.replaceChildren();
  for (const [key,value] of Object.entries(node.properties)) details.append(make("dt",key),make("dd",value));
  byId("explore").hidden=false; byId("results").replaceChildren(); byId("diagram").hidden=true;
  for (const item of byId("entities").querySelectorAll("button")) item.setAttribute("aria-current",String(item.dataset.id===node.id));
}
function search(more=false) {
  if (!more) {cursor=null;term=byId("text").value;byId("entities").replaceChildren();byId("more").hidden=true;clearSelection();}
  run({op:"search",text:term,limit:25,...(cursor?{after:cursor}:{})},data=>{
    for(const {node} of data.matches) {
      const item=make("li"),button=make("button",node.label);
      button.className="entity";button.dataset.id=node.id;const kind=make("span",node.kind);kind.className="kind";
      button.append(kind);button.onclick=()=>select(node.id);item.append(button);byId("entities").append(item);
    }
    cursor=data.next_after;byId("more").hidden=!cursor;
  });
}
function diagram(hits) {
  const edges=new Map(),labels=new Map([[selected.id,selected.label]]);
  for (const {node,path} of hits) {
    labels.set(node.id,node.label);
    for (const e of path) edges.set(JSON.stringify([e.from,e.to,e.kind]),e);
  }
  const adjacent=[...edges.values()].filter(e=>e.from===selected.id||e.to===selected.id);
  const show=adjacent.slice(0,6);
  byId("diagram").hidden=!show.length;
  if (!show.length) return;
  const canvas=byId("diagram").querySelector("canvas"),w=canvas.clientWidth||640,h=show.length*44+24,dpr=window.devicePixelRatio||1;
  canvas.width=w*dpr;canvas.height=h*dpr;canvas.style.height=h+"px";
  const ctx=canvas.getContext("2d");ctx.scale(dpr,dpr);
  const label=(str,x,y,max)=>{ctx.fillStyle="#173e33";ctx.textAlign="center";ctx.font="13px sans-serif";ctx.fillText(str,x,y,max);};
  const left=w*.22,right=w*.79,center=h/2;
  for(const [i,e] of show.entries()){
    const outgoing=e.from===selected.id, other=outgoing?e.to:e.from;
    const y=i*44+28,x1=left+w*.105,x2=right-w*.13;
    ctx.strokeStyle="#638577";ctx.beginPath();ctx.moveTo(x1,center);ctx.lineTo(x2,y);ctx.stroke();
    const tip=outgoing?[x2,y]:[x1,center],tail=outgoing?[x1,center]:[x2,y],a=Math.atan2(tip[1]-tail[1],tip[0]-tail[0]);
    ctx.beginPath();ctx.moveTo(tip[0]-8*Math.cos(a-.45),tip[1]-8*Math.sin(a-.45));ctx.lineTo(...tip);
    ctx.lineTo(tip[0]-8*Math.cos(a+.45),tip[1]-8*Math.sin(a+.45));ctx.stroke();
    label(labels.get(other)||other,right,y,w*.29);label(e.kind,right,y+15,w*.23);
  }
  label(selected.label,left,center,w*.23);
  byId("diagram-caption").textContent=show.length+" of "+adjacent.length+" adjacent relationships in these paths.";
}
function explore() {
  if (!selected) return;
  const q={op:byId("op").value,start:selected.id,depth:Number(byId("depth").value),limit:35};
  if (byId("direction").value) q.direction=byId("direction").value;
  if (byId("edge").value) q.edge_types=[byId("edge").value];
  if (q.op==="paths") q.target=byId("target").value;
  run(q,data=>{
    const list=byId("results");list.replaceChildren();diagram(data.matches);
    for(const {node,path} of data.matches) {
      const box=make("details");box.className="result";box.append(make("summary",node.label+" · "+node.kind+" · "+path.length+" hops"));
      const steps=make("ol");
      for(const edge of path) {
        const {source,revision,locator,method,simulated}=edge.evidence;
        const li=make("li");li.append(make("code",edge.from+" → "+edge.kind+" → "+edge.to),make("br"),
          document.createTextNode([method,simulated?"simulated":"source observation",source,revision,locator].join(" · ")));steps.append(li);
      }
      const button=make("button","Inspect entity");button.className="secondary";button.onclick=()=>select(node.id);
      box.append(steps,button);list.append(box);
    }
  });
}
byId("connection").onsubmit=e=>{e.preventDefault();const candidate=byId("token").value;reset();token=candidate;
  run({op:"status"},()=>{byId("workspace").hidden=false;byId("disconnect").hidden=false;byId("text").focus();});};
byId("disconnect").onclick=reset;
byId("search").onsubmit=e=>{e.preventDefault();search();};
byId("more").onclick=()=>search(true);
byId("op").onchange=()=>{byId("target-label").hidden=byId("op").value!=="paths";};
byId("explore").onsubmit=e=>{e.preventDefault();explore();};
for (const s of ["contains","depends_on","imports","modifies","builds","tests","deploys","runs_in","owned_by","references","affects","parent_of","linked_to"]){
  const option=make("option",s);option.value=s;byId("edge").append(option);
}

