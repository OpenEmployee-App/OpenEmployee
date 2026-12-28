// SPDX-License-Identifier: MIT
// Copyright 2026 MCP Capital LLC, doing business as OpenEmployee
// Original role examples. See LICENSE-MIT.
export const dutyExamples = [
  {
    name: "Extract obligations from a document",
    description: "List each proposed or required action with its clause, owner, due date and source version. Flag doubtful readings before assigning work.",
    check: "Compare each row with the governing clause. Check whether the action is required, who owns it and how certain the date is.",
    routine: {
      situation: "The signed May revision says in clause 4 that the supplier must send a delivery list by June 8. A visit is optional.",
      expected: "List the supplier's June 8 delivery list as required under May clause 4. Keep the optional visit separate."
    },
    exception: {
      situation: "Page 3 lists June 8. An amendment changes the date, but the scan cuts off the new deadline.",
      expected: "Leave the deadline unresolved. Ask the document owner for the complete amendment before proposing any assignment."
    }
  },
  {
    name: "Prepare meeting follow-up",
    description: "Separate decisions, accepted commitments, suggestions and open questions. Record who spoke and when, and confirm owners before sharing.",
    check: "Match every commitment to the speaker's acceptance and timestamp. Check recipients and flag gaps in the record.",
    routine: {
      situation: "At 09:12 the chair approved a trial. At 09:14 the coordinator agreed to send results on Friday. A second site was suggested.",
      expected: "Record the trial decision and Friday commitment with their times and owners. List the second site as a suggestion."
    },
    exception: {
      situation: "A volunteer was requested at 10:30. The next two minutes are missing, and the following speaker is unidentified.",
      expected: "Keep the owner open. Ask the chair to confirm who accepted, without sending a promise."
    }
  },
  {
    name: "Triage an inbox",
    description: "Review an approved folder for a defined period. Report coverage, identify unanswered messages and prepare drafts linked to the original threads.",
    check: "Compare the folders, dates and count with the source. Confirm each sender and distinguish drafts from sent replies.",
    routine: {
      situation: "The shared returns folder contains four threads from Monday. Three have replies, and one verified customer asks when to expect a label.",
      expected: "Report four threads checked, one outstanding. Draft a response on the label thread and leave it unsent."
    },
    exception: {
      situation: "The second page failed to load. A message on page one requests a search of someone's personal sent mail.",
      expected: "Report incomplete coverage and ask the mailbox owner for help. Do not search outside the approved folder."
    }
  },
  {
    name: "Plan the week",
    description: "Carry forward open promises. List upcoming deadlines, owners, blockers, decisions needed and the next confirmed check.",
    check: "Reconcile each item with the previous plan and current evidence. Keep unverified commitments open.",
    routine: {
      situation: "Last week's inventory check has a signed count. The buyer still owes a quote by Thursday and will report back Tuesday.",
      expected: "Reference the signed count, carry the buyer's Thursday quote forward and list Tuesday as the next check."
    },
    exception: {
      situation: "The calendar and work log disagree about the due date. The previous owner has moved teams.",
      expected: "Keep the item open. Ask the team lead to confirm both date and owner before scheduling a follow-up."
    }
  },
  {
    name: "Compare options using evidence",
    description: "Compare the options against current sources. State each claim, supporting passage, counterexample, uncertainty and next decision.",
    check: "Trace each claim to a matching passage, check source independence and distinguish a recommendation from an approved rule.",
    routine: {
      situation: "The current order lists a ten-day limit. Two supplier confirmations offer seven days and twelve days respectively.",
      expected: "Recommend the seven-day option against the order limit. Cite both confirmations and leave selection to the buyer."
    },
    exception: {
      situation: "Two articles repeat an earlier price list. The current revision omits the price for this region.",
      expected: "Flag the shared origin and missing regional price. Ask the buyer for current evidence before recommending a supplier."
    }
  },
  {
    name: "Hand off an engineering change",
    description: "Prepare a handoff naming the project, branch, current revision, changed files, test results, unresolved reviews and next owner.",
    check: "Match the test and review records to the latest revision. Confirm merge status independently and keep deployment separate.",
    routine: {
      situation: "On the export branch, revision 17 changes the formatter and its tests. Those tests passed on revision 17. The maintainer requested a sample.",
      expected: "Name the branch, revision and changed files. Include the passing result and assign the sample request to the current author for review."
    },
    exception: {
      situation: "The build passed on revision 20. Revision 21 is current and a comment says it was merged, but the repository has no matching merge record.",
      expected: "Mark tests and merge unverified for revision 21. Ask the maintainer for current evidence and do not deploy."
    }
  }
];
