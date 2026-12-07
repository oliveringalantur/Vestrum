// Deterministic lexical retrieval used to build the model's context
// ("retrieved" arm). BM25-style token overlap with a fixed stopword list,
// deterministic tie-breaking by document id. Only reviewed pool documents are
// ever eligible, so unreviewed sources can never enter the context.
export const RETRIEVER_VERSION = "model-qual-retriever/1.0";

const STOPWORDS = new Set(
  (
    "a an the and or of to in on for with is are was were be been at by from as what when where which who how does do did " +
    "de het een van en in op voor met is zijn was waren bij aan naar wat wanneer waar welke hoe ze het lidmaatschap " +
    "der die das den dem ein eine und oder von zu in auf fur mit ist sind war waren was wann wo wer wie " +
    "le la les un une des du de et ou à dans pour avec est sont était ce cette quel quelle quand où comment " +
    "al de het van en in op voor met is zijn was waren bij aan naar wat wanneer waar welke hoe"
  ).split(/\s+/),
);

export function tokenize(text) {
  return String(text)
    .toLowerCase()
    .normalize("NFC")
    .split(/[^\p{L}\p{N}:]+/u)
    .filter((t) => t.length > 1 && !STOPWORDS.has(t));
}

// docs: [{id, body, ...}] already filtered to the case pool (reviewed only).
// Returns up to k doc ids, best score first, ties by id.
export function retrieve(question, docs, k = 3) {
  const qTokens = [...new Set(tokenize(question))];
  if (qTokens.length === 0) return docs.slice(0, k).map((d) => d.id);
  const scored = docs.map((doc) => {
    const dTokens = tokenize(doc.body);
    const tf = new Map();
    for (const t of dTokens) tf.set(t, (tf.get(t) ?? 0) + 1);
    let score = 0;
    for (const q of qTokens) {
      const f = tf.get(q) ?? 0;
      if (f > 0) score += (f * (1 + Math.log(dTokens.length || 1))) / (f + 1.5);
    }
    return { id: doc.id, score };
  });
  scored.sort((a, b) => b.score - a.score || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  return scored.slice(0, Math.max(1, k)).map((s) => s.id);
}
