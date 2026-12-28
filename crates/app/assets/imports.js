export const limitations = {
  excluded_attachment: "Attachments and enclosed messages are not included.",
  skipped_formula: "Formula results are not included.",
  text_limit: "Only the first part of the text is included.",
  record_limit: "The file has more sections than the reader can include.",
  page_limit: "Only part of the document was scanned.",
  no_text: "Some sections have no readable text.",
  low_confidence: "Check the scanned text against the original for recognition errors.",
  missing_page: "The reader could not extract every page.",
  machine_transcript: "Check the automatic transcript against the recording.",
  unsupported_part: "Some content was hidden or could not be read."
};

export function fileImports({ node, button, field, input, option, form, api, read, send, run,
  active, open, side, results, source }) {
  const section = node("details"), body = node("div");
  const path = "collections/" + source.id + "/files";
  section.append(node("summary", "Import a file"), body);
  side.append(section);
  section.ontoggle = () => {
    if (section.open) run(async () => {
      const [limits, pending] = await Promise.all([read("files"), read(path)]);
      if (!active()) return;
      body.replaceChildren(node("p", "Review the extracted text privately. Publishing makes it searchable by this collection's members."));
      const file = input(), title = input(true, 512), id = input(true, 512), version = input();
      const type = node("select"), consent = input(false);
      for (const kind of ["reference", "procedure", "record", "communication"]) type.append(option(kind, kind));
      consent.type = "checkbox";
      const allow = field("Transcription is authorized for this recording", consent);
      allow.hidden = true;
      file.type = "file";
      file.accept = limits.formats.map(s => "." + s).join(",");
      version.type = "number";
      version.min = "0";
      version.value = "0";
      file.onchange = () => {
        const selected = file.files[0];
        if (!selected) return;
        id.value = selected.name;
        title.value = selected.name.replace(/\.[^.]+$/, "");
        allow.hidden = !/\.(wav|mp3|flac|ogg)$/i.test(selected.name);
        consent.checked = false;
        consent.required = !allow.hidden;
      };
      let attempt;
      const upload = form(async () => {
        const value = file.files[0];
        if (!value?.size || value.size > limits.max_bytes) throw new Error("Choose a nonempty file under the size limit.");
        const bytes = new Uint8Array(await value.arrayBuffer());
        if (!active()) return;
        const chunks = [];
        for (let i=0;i<bytes.length;i+=24576) chunks.push(String.fromCharCode(...bytes.subarray(i, i+24576)));
        attempt ||= crypto.randomUUID();
        const item = await api("/knowledge/" + path, {
          method: "POST", headers: { "Idempotency-Key": attempt },
          body: JSON.stringify({ name: value.name, external_id: id.value.trim(), title: title.value.trim(),
            expected_revision: Number(version.value), authority: type.value, content_base64: btoa(chunks.join("")),
            allow_transcription: !allow.hidden && consent.checked })
        });
        if (!active()) return;
        attempt = null;
        upload.reset();
        section.open = false;
        review(item);
      });
      upload.oninput = () => { attempt = null; };
      upload.append(field("Source file", file), node("small", "Up to " + limits.max_bytes / 1048576 + " MiB. " +
        limits.formats.join(", ")), allow, field("File title", title), field("Source record ID", id),
        field("Existing revision (0 for new)", version), field("Authority", type), button("Extract for review", null, ""));
      body.append(upload);
      const resumed = node("div");
      body.append(resumed);
      function list(records) {
        resumed.replaceChildren();
        if (records.length) resumed.append(node("h3", "Your pending reviews"));
        for (const item of records) {
          resumed.append(button(item.title, () => run(async () => {
            const saved = await read("files/" + item.id);
            if (active()) { section.open = false; review(saved); }
          })));
        }
        if (records.length === 25) resumed.append(button("Older reviews", () => run(async () => {
          list(await read(path + "?before=" + records.at(-1).id));
        })));
      }
      list(pending);
    });
  };

  function review(item) {
    const {metadata, extraction} = item;
    if (item.publication) {
      results.replaceChildren(node("p", "Already published as revision " + item.publication.revision + "."));
      return;
    }
    const panel = node("section", "", "import-review");
    const intro = node("header");
    const description = node("div");
    const heading = node("h2", metadata.title);
    heading.tabIndex = -1;
    const count = extraction.records.length;
    description.append(node("span","Private review","badge"), heading,
      node("small", count + (count === 1 ? " section" : " sections") + " for " + source.label));
    const later = button("Review later", () => open(source.id, "Resume under Import a file."));
    intro.append(description, later);
    const info = node("details");
    const details = node("dl");
    for (const [key, value] of [["File", metadata.name], ["Type", metadata.authority],
      ["Record ID", metadata.external_id], ["File SHA-256", metadata.sha256]]) {
      details.append(node("dt", key), node("dd", value));
    }
    info.append(node("summary", "File details"), details);
    const facts = node("div", "", "import-facts");
    facts.append(info, node("small", "Review expires " + new Date(item.expires_at).toLocaleString()));
    panel.append(intro, facts);
    const oldDeck = metadata.format === "pptx" &&
      extraction.records.some(r => !/^Slide [1-9]\d* \/ part /.test(r.locator));
    const oldDocument = ["odt","odp"].includes(metadata.format) && extraction.records.some(r => !r.odf);
    if (oldDeck || oldDocument) {
      panel.append(node("p", oldDocument
        ? "This older review may include notes or hidden content. Discard it and import the OpenDocument file again."
        : "This older review may include hidden slides or objects. Discard it and import the presentation again before publishing.", "import-notes"));
    }
    if (extraction.warnings.length) {
      const notes = node("div", "", "import-notes");
      notes.append(node("strong", "Check before publishing"));
      for (const warning of extraction.warnings) {
        notes.append(node("p", limitations[warning] || warning.replaceAll("_", " ")));
      }
      panel.append(notes);
    }
    const ack = input(false);
    ack.type = "checkbox";
    const publish = form(async () => {
      if (oldDeck || oldDocument) return;
      const outcome = await send("files/" + item.id + "/publish", { digest: item.digest, accept_partial: ack.checked });
      if (active()) await open(source.id, "Published " + metadata.title + " as revision " + outcome.revision + ".");
    });
    if (extraction.warnings.length && !oldDeck && !oldDocument) {
      ack.required = true;
      publish.append(field("I've reviewed these limitations and accept this extraction", ack));
    }
    const actions = node("div", "", "import-actions");
    const submit = button("Publish to " + source.label, null, "");
    const discard = button("Discard extraction", () => {
      submit.disabled = actions.hidden = true;
      confirm.hidden = false;
      keep.focus();
    }, "quiet");
    const confirm = node("div", "", "import-actions");
    confirm.hidden = true;
    const keep = button("Keep review", () => {
      confirm.hidden = true;
      submit.disabled = actions.hidden = false;
      discard.focus();
    });
    confirm.append(node("strong", "Discard this private review?"), keep, button("Discard review", () => run(async () => {
      await send("files/" + item.id, null, "DELETE");
      if (active()) await open(source.id, "Extraction discarded.");
    }), "secondary"));
    if (!oldDeck && !oldDocument) actions.append(submit);
    actions.append(discard);
    publish.append(actions, confirm);
    const text = node("div", "", "file-preview");
    for (const record of extraction.records) {
      const label = record.json ? [record.locator] : [record.locator, record.method];
      if (record.json && metadata.format === "json") label.unshift("Line " + record.json.line);
      if (record.confidence_percent != null) label.push(record.confidence_percent + "% confidence");
      if (record.time_ms) label.push(record.time_ms.map(t => t / 1000 + "s").join(" to "));
      text.append(node("small", label.join(" / ")), node("pre", record.text));
    }
    text.tabIndex = 0;
    text.setAttribute("aria-label", "Extracted text");
    panel.append(text, publish);
    results.replaceChildren(panel);
    heading.focus();
  }
}
