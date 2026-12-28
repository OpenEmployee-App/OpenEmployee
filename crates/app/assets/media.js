export const moment = ms => Math.floor(ms / 60000) + ":" + String(Math.floor(ms % 60000 / 1000)).padStart(2, "0")
  + (ms % 1000 ? "." + String(ms % 1000).padStart(3, "0") : "");

export function mediaDesk({ node, button, field, input, option, form, read, send, run,
  active, result, results, source, side, models, teams, employee }) {
  const path = "collections/" + source.id + "/media";
  const check = () => Object.assign(input(false), { type: "checkbox", autocomplete: "off" });
  const ranges = intervals => intervals.map(([start,end]) => moment(start) + " to " + moment(end)).join(", ");
  const audio = format => ["wav", "flac", "mp3", "ogg"].includes(format);
  const consentLabel = "Include timed transcript excerpts in media search";
  function transcript(cues) {
    const card = node("div", "", "media-transcript");
    card.setAttribute("role", "group");
    card.setAttribute("aria-label", "Machine transcript");
    card.append(node("strong", "Machine transcript"));
    if (!cues.length) {
      card.append(node("small", "No transcript returned for this clip."));
      return card;
    }
    const lines = node("dl");
    for (const cue of cues) {
      lines.append(node("dt", moment(cue.start_ms) + " to " + moment(cue.end_ms)), node("dd", cue.text));
    }
    card.append(lines, node("small", "Excerpts only. Check the original for wording and speakers."));
    return card;
  }
  function coverage(data, title) {
    const card = node("div", "", "media-coverage");
    card.setAttribute("role","group");
    card.setAttribute("aria-label",title);
    card.append(node("strong", title));
    const line = text => card.append(node("p",text));
    let last;
    if (data.kind === "video") {
      const samples = data.sample_times_ms;
      last = moment(samples.at(-1));
      line((samples.length === 1 ? "One still frame at " : "Still frames at ") + samples.map(moment).join(", ") + ".");
      if (samples[0]) line("No frames before " + moment(samples[0]) + ".");
      if (samples.length > 1) line("Nothing between those frames was sampled.");
      if (!data.soundtrack_indexed) line("Soundtrack not included.");
    } else {
      last = moment(data.intervals_ms.at(-1)[1]);
      line("Audio: " + ranges(data.intervals_ms) + ".");
      if (data.gaps_ms.length) line("Missing audio: " + ranges(data.gaps_ms) + ".");
    }
    if (data.truncated === true) line("Processing stopped early. Nothing after " + last + " was included.");
    else if (data.truncated == null) line("Unknown whether processing stopped early. Last sample: " + last + ".");
    else if (data.kind === "video") line("The last frame does not show where the recording ends.");
    return card;
  }
  const locate = loc => {
    if (loc.kind === "video") return "Video sample / " + moment(loc.at_ms);
    if (loc.kind === "audio") return "Audio / " + moment(loc.start_ms) + " to " + moment(loc.end_ms);
    const [x, y, w, h] = loc.region;
    return (loc.page ? "Page " + loc.page : "Image") + " / " + w + " x " + h + " at " + x + ", " + y
      + " on " + loc.canvas.join(" x ");
  };
  side.append(button("Media search", () => run(show)));

  async function show() {
    const cfg = await read(path);
    if (!active()) return;
    const panel = node("section", "", "media-panel");
    const controls = node("div", "", "media-tabs");
    const body = node("div");
    const current = cfg.active;
    panel.append(node("p", "MEDIA / " + source.label, "eyebrow"), node("h2", "Find related media"));
    if (current?.available) {
      panel.append(node("small", "Processor: " + current.label + " / " + current.settings.model_revision),
        node("p", "Search by phrase or compare a local file with approved media. A match points to the published description and location. Originals are not stored."));
      if (cfg.drive) panel.append(node("small", "Checks up to eight recent Drive files. Use an exact name or ID to prioritize a file."));
    } else {
      panel.append(node("p", "No eligible media processor is active for this collection."));
    }
    panel.append(controls, body);
    results.replaceChildren(panel);
    results.focus();
    const tabs = [];
    if (current?.available && employee.verified) {
      tabs.push(["Search by phrase", () => editor("text")], ["Find similar media", () => editor("file")]);
      if (cfg.can_publish) tabs.push(
        cfg.drive ? ["Choose Drive file", drivePicker] : ["Index media", () => editor("index")],
        ["Pending reviews", pending]);
    } else if (!employee.verified) {
      panel.insertBefore(node("p", "Verify your own identity under My identity before indexing or searching media."), controls);
    }
    if (cfg.can_configure) tabs.push(["Media settings", configure]);
    function choose(i) {
      for (const [j, b] of [...controls.children].entries()) b.setAttribute("aria-pressed", String(i === j));
      body.replaceChildren();
      return tabs[i][1]();
    }
    tabs.forEach(([label], i) => controls.append(button(label, () => run(() => choose(i)))));
    if (tabs.length) await choose(0);

    function configure() {
      const picker = node("select"), revision = input(true, 384), dimensions = input();
      picker.required = true;
      picker.append(option("", "Choose a media profile"));
      for (const entry of models.filter(m => m.profile.max_call_micros != null)) {
        const p = entry.profile;
        if (!p.teams?.length && !p.seats?.length) picker.append(option(entry.id, p.label));
        for (const team of teams.filter(t => p.teams?.includes(t.id))) picker.append(option(entry.id + ":" + team.id, p.label + " / " + team.label));
      }
      const previous = current?.settings;
      if (previous) picker.value = previous.profile_id + (previous.team_id ? ":" + previous.team_id : "");
      revision.value = previous?.model_revision || "";
      Object.assign(dimensions, { type: "number", min: 2, max: 4096, value: previous?.dimensions || 768 });
      const settings = form(async () => {
        const [profile_id, team_id] = picker.value.split(":");
        await send(path, { expected: current?.id || null, settings: {
          profile_id, team_id, model_revision: revision.value.trim(), dimensions: Number(dimensions.value)
        } }, "PUT");
        if (active()) await show();
        return "Media settings saved.";
      });
      settings.append(node("p", cfg.drive
        ? "Sync file names and versions in this Drive folder. Only files you select and approve will be sampled. Changing the profile clears existing samples."
        : "Choose a profile that embeds text, PNG and WAV in the same vector space. Changing these settings starts an empty media index. Reviewed text stays in company knowledge."),
        field("Media model profile", picker), field("Pinned model revision", revision),
        field("Vector dimensions", dimensions), button("Enable media search", null, ""));
      if (current) settings.append(button("Disable media search", () => run(async () => {
        await send(path, { expected: current.id, settings: null }, "PUT");
        if (active()) await show();
        return "Media processing disabled for this collection.";
      })));
      body.append(settings);
    }

    function drivePicker() {
      const id = input(true, 512);
      const pick = form(async () => {
        const value = id.value.trim();
        const link = /^https:\/\/drive\.google\.com\/file\/d\/([A-Za-z0-9_-]+)(?:\/view)?(?:[?#].*)?$/.exec(value);
        const external_id = link ? link[1] : value;
        if (!/^[A-Za-z0-9_-]+$/.test(external_id)) throw new Error("Enter a Drive file link or its file ID.");
        const file = await send(path + "/drive/preview", { external_id, configuration:current.id });
        if (!active() || !pick.isConnected) return;
        const consent = check(), recording = check(), transcribe = check();
        transcribe.oninput = () => { consent.checked = false; };
        consent.required = true;
        const timed = !["png","jpeg"].includes(file.format);
        const request_id = crypto.randomUUID();
        const prepare = form(async () => {
          const data = {source:file, consent:{configuration:current.id, request_id,
            process:consent.checked, recording:recording.checked, transcribe:transcribe.checked}};
          consent.checked = recording.checked = transcribe.checked = false;
          const response = await send(path + "/drive/reviews", data);
          if (active() && prepare.isConnected) review(response);
        });
        const heading = node("h3",file.title);
        heading.tabIndex = -1;
        prepare.append(heading, node("small", "Drive version " + file.version + " / " +
          file.format.toUpperCase() + " / " + Math.ceil(file.size/1024) + " KiB"));
        if (file.size > 4194304 || !file.size) {
          prepare.append(node("p","Select a nonempty Drive file up to 4 MiB."));
        } else {
          if (timed) {
            recording.required = true;
            prepare.append(node("p",["mp4","webm"].includes(file.format)
              ? "Up to eight still frames, five seconds apart. No soundtrack."
              : "Only the first 60 seconds of audio can be sampled."),
              field("I am authorized to process this recording",recording));
            if (audio(file.format)) prepare.append(field(consentLabel, transcribe));
          }
          prepare.append(field("Send samples from this version once to " + current.label, consent),
            button("Prepare media for review", null, ""));
        }
        prepare.append(button("Choose another file", () => { body.replaceChildren(); drivePicker(); }, "quiet"));
        body.replaceChildren(prepare);
        heading.focus();
      });
      pick.append(field("Drive file link or ID", id), node("small","Use a file in this synchronized folder. Checking its version does not download it."),
        button("Check file", null, ""));
      body.append(pick);
      id.focus();
    }

    function editor(mode) {
      const indexing = mode === "index", text = mode === "text";
      const phrase = input(true, 512), file = input(), title = input(true, 512), id = input(true, 512), expected = input();
      const consent = check(), recording = check(), transcribe = check();
      const transcriptOption = field(consentLabel, transcribe);
      transcriptOption.hidden = true;
      consent.required = true;
      const authorize = field("I am authorized to process this recording", recording);
      authorize.hidden = true;
      Object.assign(file, { type: "file", accept: cfg.formats.map(s => "." + s).join(",") });
      Object.assign(expected, { type: "number", min: 0, value: 0 });
      let requestId;
      const actions = form(async () => {
        const data = { consent: { configuration: current.id, request_id: requestId ||= crypto.randomUUID(),
          process: consent.checked, recording: recording.checked, transcribe: transcribe.checked } };
        consent.checked = recording.checked = transcribe.checked = false;
        if (text) data.text = phrase.value.trim();
        else {
          const item = file.files[0];
          if (!item?.size || item.size > cfg.max_bytes) throw new Error("Choose a nonempty file up to 8 MiB.");
          const chunks = [], bytes = new Uint8Array(await item.arrayBuffer());
          if (!active() || !panel.isConnected) return;
          for (let i = 0; i < bytes.length; i += 24576) chunks.push(String.fromCharCode(...bytes.subarray(i, i + 24576)));
          data.file = { format: item.name.split(".").at(-1).toLowerCase(), content_base64: btoa(chunks.join("")) };
        }
        if (indexing) Object.assign(data, { external_id: id.value.trim(), title: title.value.trim(), expected_revision: Number(expected.value) });
        const response = await send(path + (indexing ? "/reviews" : "/search"), data);
        if (!active() || !panel.isConnected) return;
        requestId = null;
        if (indexing) review(response);
        else {
          const hits = node("section");
          hits.append(node("h3", response.hits.length ? "Related media" : "No matching media"));
          if (response.comparison_coverage) hits.append(coverage(response.comparison_coverage, "Your comparison file"));
          else if (response.truncated) hits.append(node("p", "The comparison used only the first part of the file.", "usage-alert"));
          for (const row of response.hits) {
            const article = result({...row.hit, locator:locate(row.location), excerpt:row.description || row.hit.excerpt}, "", row.sample_id);
            const actions = article.querySelector(".knowledge-hit-actions");
            if (row.transcript) actions.before(transcript(row.transcript));
            if (row.coverage) {
              const scope = coverage(row.coverage, "Indexed in this recording");
              scope.id = "media-coverage-" + row.sample_id;
              actions.before(scope);
              const inspect = actions.querySelector(".knowledge-proof button");
              inspect.setAttribute("aria-describedby", inspect.getAttribute("aria-describedby") + " " + scope.id);
            }
            const details = node("details", "", "media-origin");
            details.append(node("summary", "Index details"),
              node("small", "Source revision " + row.hit.revision + " / Model " + row.model_revision),
              node("small", "Cosine similarity " + row.similarity.toFixed(3)),
              node("small", "Source SHA-256: " + row.source_sha256));
            article.append(details);
            hits.append(article);
          }
          body.replaceChildren(actions, hits);
          hits.tabIndex = -1;
          hits.focus();
        }
      });
      file.onchange = () => {
        const name = file.files[0]?.name || "";
        authorize.hidden = !/\.(wav|flac|mp3|ogg|mp4|webm)$/i.test(name);
        recording.required = !authorize.hidden;
        transcriptOption.hidden = !indexing || !audio(name.split(".").at(-1).toLowerCase());
        transcribe.checked = false;
        if (indexing) { id.value = name; title.value = name.replace(/\.[^.]+$/, ""); }
      };
      actions.oninput = event => {
        if (event.target === consent || event.target === recording) return;
        requestId = null;
        consent.checked = false;
        if (event.target !== transcribe) recording.checked = transcribe.checked = false;
      };
      if (text) actions.append(field("Media search phrase", phrase));
      else actions.append(field(indexing ? "Media to index" : "Comparison file", file), node("small", "Up to 8 MiB. " +
        cfg.formats.join(", ") + ". Up to four PDF pages, 60 seconds of audio or eight video samples at 5-second intervals. Video sound is excluded."), authorize);
      if (indexing) actions.append(transcriptOption, field("Title", title), field("Source record ID", id), field("Current revision (0 for new)", expected));
      actions.append(field("Send this " + (text ? "phrase" : "file's normalized samples") + " once to " + current.label + " for " + source.label, consent),
        button(indexing ? "Prepare media for review" : "Find matches", null, ""));
      body.append(actions);
    }

    async function pending() {
      const items = await read(path + "/reviews");
      if (!active() || !panel.isConnected) return;
      if (!items.length) body.append(node("p", "No pending media reviews."));
      for (const item of items) body.append(button(item.payload.source.title, () => review(item)));
    }

    function review(item) {
      const { source: file, segments, truncated, drive } = item.payload;
      const intro = node("section", "", "file-check");
      const details = node("details", "", "media-origin");
      details.append(node("summary", "Source details"),
        node("small", file.external_id + " / Collection revision " + file.expected_revision),
        node("small", "Source SHA-256: " + file.sha256));
      intro.append(node("p", "PRIVATE MEDIA REVIEW", "eyebrow"), node("h3", file.title),
        node("small", drive ? "Drive version " + drive.version + " / Access follows the original file."
          : "Collection revision " + file.expected_revision),
        node("p", "Review each description before publishing to this collection. These are references, not proof of an event."),
        node("small", "Review expires " + new Date(item.expires_at).toLocaleString()));
      if (item.coverage) intro.append(coverage(item.coverage, "What will be indexed"));
      intro.append(details);
      const list = node("div", "", "file-preview");
      list.tabIndex = 0;
      list.setAttribute("aria-label", "Media descriptions");
      for (const part of segments) {
        list.append(node("small", locate(part.locator)), node("p", part.description));
        if (part.transcript) list.append(transcript(part.transcript));
      }
      const partial = check();
      const publish = form(async () => {
        const receipt = await send("media/reviews/" + item.id + "/publish", { digest: item.digest, accept_partial: partial.checked });
        if (active()) await show();
        return "Published " + file.title + " as revision " + receipt.revision + ".";
      });
      if (truncated) {
        partial.required = true;
        publish.append(field(item.coverage ? "I understand this recording is only partially indexed"
          : "I understand this index covers only the first part of the file", partial));
      }
      publish.append(button("Publish media to " + source.label, null, ""), button("Discard review", () => run(async () => {
        await send("media/reviews/" + item.id, null, "DELETE");
        if (active()) await show();
        return "Media review discarded.";
      })));
      body.replaceChildren(intro, list, publish);
      intro.tabIndex = -1;
      intro.focus();
      intro.scrollIntoView({block:"start"});
    }
  }
}
