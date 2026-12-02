// Legacy Azure Document Intelligence OCR (`AZURE_DI_TRANSFORMATION` of
// `open-sse/config/ocrRegistry.ts`): the analyze request built for a base,
// model and document, and the Mistral-shaped answer read from a finished
// analysis (or the error the legacy handler's catch turns into a 500).
import { writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const { AZURE_DI_TRANSFORMATION } = await import(`${root}open-sse/config/ocrRegistry.ts`);

const documents = [
  { type: "document_url", document_url: "https://docs.example/a.pdf" },
  { type: "image_url", image_url: "https://img.example/b.png" },
  { document_url: "data:application/pdf;base64,QUJD" },
  { image_url: "data:image/png;base64" },
  { document_url: "", image_url: "https://img.example/c.png" },
  { document_url: null, image_url: "https://img.example/d.png" },
  { image_url: { url: "https://img.example/e.png" } },
  { document_url: 42 },
  {},
];
const requests = [];
for (const base of ["https://res.cognitiveservices.azure.com", "https://res.example/sub///"]) {
  for (const document of documents) {
    const { url, init } = AZURE_DI_TRANSFORMATION.buildRequest({ baseUrl: base, token: "azure-key", body: { document }, modelId: "prebuilt-read" });
    requests.push({ base, document, url, headers: init.headers, body: init.body });
  }
}
const answers = [
  { status: "succeeded", analyzeResult: { content: "# Title\nbody", pages: [{}, {}, {}] } },
  { status: "succeeded", analyzeResult: { content: "x" } },
  { status: "succeeded", analyzeResult: { pages: [] } },
  { status: "succeeded", analyzeResult: { content: null, pages: "ab" } },
  { status: "succeeded", analyzeResult: { content: 7, pages: {} } },
  { status: "succeeded" },
  {},
  [],
  null,
];
const parsed = answers.map((answer) => {
  try {
    return { answer, result: AZURE_DI_TRANSFORMATION.parseResponse(answer) };
  } catch (error) {
    return { answer, thrown: true };
  }
});
writeFileSync(out, `${JSON.stringify({ requests, parsed }, null, 1)}\n`);
