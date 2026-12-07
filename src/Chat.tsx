import { useEffect, useRef, useState } from "react";
import { ArrowUp, BookOpen, Feather } from "lucide-react";
import { askEngine, engineStatus } from "./splash";
import { call } from "./client";
import type { Locator, Overview, SplashCitation } from "./types";

type Turn = { question: string; text?: string; citations?: SplashCitation[] };
export function Chat({ desk, open, vault }: { desk: Overview; open: (l: Locator) => void; vault: () => void }) {
  const [turns, setTurns] = useState<Turn[]>([]);
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const epoch = useRef(0);
  const bottom = useRef<HTMLDivElement>(null);
  useEffect(() => { epoch.current++; setTurns([]); setBusy(false); }, [desk]);
  useEffect(() => { if (turns.length) bottom.current?.scrollIntoView({block:"nearest"}); }, [turns]);
  async function send() {
    const question = draft.trim();
    if (!question || busy) return;
    const generation = epoch.current;
    setBusy(true); setDraft(""); setTurns(prev => [...prev, {question}]);
    let text: string, citations: SplashCitation[] = [];
    try {
      if ((await engineStatus()).state === "ready") {
        const reply = await askEngine(question);
        if ("result" in reply) { text = reply.result.answer || reply.result.reason; citations = reply.result.citations; }
        else text = reply.error;
      } else {
        const passages = await call("passages", question);
        citations = passages.slice(0,3);
        text = citations.length ? "The local model is unavailable. These passages matched your search." : "The local model is unavailable. No passages matched those words.";
      }
    } catch { text = "This question could not be completed on this device."; }
    if (generation !== epoch.current) return;
    setTurns(prev => [...prev.slice(0,-1), {question,text,citations}]); setBusy(false);
  }
  return <section className="conversation" aria-label="Conversation">
    <button className="chatVault" onClick={vault}><BookOpen size={16}/> {desk.sampleCount ? "Clinton email archive" : "Session vault"} · {desk.sources.length} sources</button>
    {turns.length === 0 ? <div className="chatWelcome"><Feather size={32}/><h1>What would you like to know?</h1></div> :
      <div className="chatTurns" aria-live="polite">{turns.map((t,i)=><article key={i}><p className="userTurn">{t.question}</p><p>{t.text ?? "Searching your vault…"}</p>{t.citations?.map((c,j)=><button className="chatCitation" key={j} onClick={()=>open(c.locator)}><BookOpen size={14}/>{desk.sources.find(s=>s.id===c.source)?.subject || "Open original"}</button>)}</article>)}<div ref={bottom}/></div>}
    <form className="composer" onSubmit={e=>{e.preventDefault();void send();}}>
      <textarea rows={2} placeholder="Ask your vault…" aria-label="Message Vestrum" value={draft} maxLength={1024} onChange={e=>setDraft(e.target.value)} onKeyDown={e=>{if(e.key==="Enter"&&!e.shiftKey&&!e.nativeEvent.isComposing){e.preventDefault();void send();}}}/>
      <button disabled={busy || !draft.trim()} aria-label="Send message"><ArrowUp size={21}/></button>
    </form>
  </section>;
}
