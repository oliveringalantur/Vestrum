import { useEffect, useRef, useState } from "react";
import { Download, FileText } from "lucide-react";
import type { Original, PassageSpan } from "./types";
import { date, Modal } from "./ui";
import { download } from "./envelope";
export function SourceReader({
  source,
  span,
  close,
  review,
  remove,
}: {
  source: Original;
  span?: PassageSpan;
  close: () => void;
  review: () => Promise<void>;
  remove: () => Promise<void>;
}) {
  const [confirm, setConfirm] = useState(false);
  const markRef = useRef<HTMLElement>(null);
  useEffect(() => {
    if (!span) return;
    let raf1 = 0;
    let raf2 = 0;
    // Wait for <dialog>.showModal() top-layer flex layout to settle before
    // centering the highlighted <mark> inside the inner <pre> scroller.
    const centerMark = () => {
      const mark = markRef.current;
      const pre = mark?.parentElement;
      if (!pre || !mark) return;
      const preRect = pre.getBoundingClientRect();
      const markRect = mark.getBoundingClientRect();
      if (preRect.height <= 0) return;
      const target =
        pre.scrollTop +
        (markRect.top - preRect.top) -
        (preRect.height - markRect.height) / 2;
      pre.scrollTop = Math.max(0, target);
    };
    centerMark();
    raf1 = window.requestAnimationFrame(() => {
      centerMark();
      raf2 = window.requestAnimationFrame(centerMark);
    });
    return () => {
      window.cancelAnimationFrame(raf1);
      window.cancelAnimationFrame(raf2);
    };
  }, [source, span]);
  const bytes = new TextEncoder().encode(source.body);
  const decode = (a: number, b?: number) =>
    new TextDecoder().decode(bytes.slice(a, b));
  const { meta } = source;
  const raw = () => Uint8Array.from(atob(source.eml), (c) => c.charCodeAt(0));
  return (
    <Modal title="Original correspondence" close={close}>
      <div className="reader">
        <FileText size={24} />
        <h2>{meta.subject}</h2>
        <p>
          {meta.sender} &lt;{meta.address}&gt;
          <br />
          {date(meta.time, true)}
        </p>
        <pre>
          {span ? (
            <>
              {decode(0, span.start)}
              <mark ref={markRef}>{decode(span.start, span.end)}</mark>
              {decode(span.end)}
            </>
          ) : (
            source.body ||
            "This message has no supported plain-text body. Download the original to inspect its MIME parts."
          )}
        </pre>
        <small>First plain-text body · SHA-256 {meta.id.slice(0, 12)}…</small>
        <div className="actions">
          <button
            onClick={() =>
              download(
                new Blob([raw()], { type: "message/rfc822" }),
                meta.id + ".eml",
              )
            }
          >
            <Download size={15} /> Original EML
          </button>
          <button onClick={review}>
            {meta.reviewed ? "Exclude from answers" : "Include in answers"}
          </button>
          <button onClick={() => (confirm ? void remove() : setConfirm(true))}>
            {confirm ? "Confirm removal" : "Remove source"}
          </button>
        </div>
      </div>
    </Modal>
  );
}
