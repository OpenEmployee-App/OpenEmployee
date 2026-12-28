const token = location.pathname.split("/").at(-1);
const route = "/api/v1/shared/" + encodeURIComponent(token);
const status = document.getElementById("verification-status");
const send = document.getElementById("send-code");
const form = document.getElementById("verify");
const field = document.getElementById("verification-code");
const download = form.querySelector("button");

send.addEventListener("click", async () => {
  send.disabled = true;
  download.disabled = true;
  const previousCode = field.value;
  status.textContent = "Requesting a code...";
  try {
    const response = await fetch(route + "/challenge", {method: "POST", credentials: "omit"});
    if (response.ok) {
      status.textContent = "Code sent. Check your inbox.";
      // Email can arrive before the server's acknowledgment.
      if (field.value === previousCode) field.value = "";
      field.focus();
      send.textContent = "Send another code";
    } else if (response.status >= 500) {
      throw new Error("Delivery uncertain");
    } else {
      status.textContent = "We couldn't send a code. Check for a recent email or ask the sender for a new link.";
    }
  } catch {
    status.textContent = "We couldn't confirm delivery. Check your inbox for the newest code. Wait a minute before requesting another.";
    field.focus();
  } finally {
    send.disabled = false;
    download.disabled = false;
  }
});

form.addEventListener("submit", async event => {
  event.preventDefault();
  if (download.disabled) return;
  download.disabled = send.disabled = true;
  const code = field.value.trim().toLowerCase();
  field.value = "";
  status.textContent = "Verifying...";
  try {
    const response = await fetch(route + "/download", {
      method: "POST", credentials: "omit",
      headers: {"Content-Type": "application/json"}, body: JSON.stringify({code})
    });
    if (response.status >= 500) throw new Error("Download uncertain");
    if (!response.ok) {
      status.textContent = "The code or link is no longer valid.";
      field.focus();
      return;
    }
    const proof = response.headers.get("X-OpenEmployee-File-Grant");
    if (!proof) throw new Error("Incomplete download");
    const file = await response.blob();
    const check = await fetch(route + "/download", {
      method: "HEAD", credentials: "omit", cache: "no-store",
      headers: {"X-OpenEmployee-File-Grant": proof}
    });
    if (check.status !== 204) {
      status.textContent = "This file is no longer available. Ask the sender for a new link.";
      return;
    }
    const url = URL.createObjectURL(file);
    const link = document.createElement("a");
    link.href = url;
    link.download = "shared-artifact";
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    status.textContent = "Download ready. The code has been used.";
  } catch {
    status.textContent = "We couldn't confirm the download. Check your downloads first. If the file is missing, request a new code after a minute.";
    send.disabled = false;
    send.focus();
  } finally {
    download.disabled = send.disabled = false;
  }
});
