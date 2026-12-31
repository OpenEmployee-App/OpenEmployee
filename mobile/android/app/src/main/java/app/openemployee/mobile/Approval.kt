package app.openemployee.mobile

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties

// Both surfaces use the same snapshot. No model-generated summary, inferred
// currency or truncated destination can stand in for the proposed effect.
@Composable
private fun ChangeSummary(proposal: Approval) {
    val type = MaterialTheme.typography
    Column(Modifier.fillMaxWidth().background(
        Brush.linearGradient(listOf(forest, Color(0xFF185947))), RoundedCornerShape(20.dp)
    ).padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(Modifier.semantics(mergeDescendants = true) {}, verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Icon(Icons.Outlined.Person, "Employee", tint = mint)
            Text(proposal.employee, color = mint, fontWeight = FontWeight.SemiBold, style = type.titleMedium)
        }
        Text(proposal.action, color = Color.White, fontWeight = FontWeight.Bold, style = type.headlineSmall,
            modifier = Modifier.semantics { heading() })
        HorizontalDivider(color = Color.White.copy(alpha = 0.25f))
        ValueLine("Target", proposal.target, inverse = true)
        ValueLine("Connection", proposal.connection, inverse = true)
    }
    Column(Modifier.fillMaxWidth().background(Color.White, RoundedCornerShape(18.dp)).padding(18.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text("Proposed change", style = type.titleMedium, color = forest, fontWeight = FontWeight.Bold,
            modifier = Modifier.semantics { heading() })
        if (proposal.changes.isEmpty()) Text("No additional fields.", style = type.bodyMedium)
        proposal.changes.forEach { (label, value) ->
            HorizontalDivider(color = forest.copy(alpha = 0.12f))
            ValueLine(label, value)
        }
    }
    var expanded by remember(proposal) { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth().background(Color.White, RoundedCornerShape(16.dp))) {
        Row(Modifier.fillMaxWidth().clickable(role = Role.Button) { expanded = !expanded }
            .semantics { stateDescription = if (expanded) "Expanded" else "Collapsed" }
            .heightIn(min = 52.dp).padding(horizontal = 16.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Outlined.Code, null, tint = forest)
            Text("Exact details", color = forest, fontWeight = FontWeight.SemiBold,
                modifier = Modifier.weight(1f).padding(horizontal = 10.dp))
            Icon(if (expanded) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, null, tint = forest)
        }
        if (expanded) SelectionContainer {
            Column(Modifier.padding(start = 16.dp, end = 16.dp, bottom = 16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp)) {
                ExactValue("Capability", proposal.capability)
                ExactValue("Connection ID", proposal.connectionId)
                ExactValue("Resource", proposal.target)
                ExactValue("Arguments", proposal.arguments)
                ExactValue("Employee ID", proposal.seatId)
                ExactValue("Task ID", proposal.taskId)
                ExactValue("Task revision", proposal.revision.toString())
                ExactValue("Proposal ID", proposal.proposalId)
                ExactValue("Proposal digest", proposal.digest)
                proposal.receipts.forEach { ExactValue("Receipt ID", it) }
            }
        }
    }
}

@Composable
private fun ExactValue(label: String, value: String) {
    Column {
        Text(label, color = forest, style = MaterialTheme.typography.labelLarge)
        Text(value, style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.Monospace)
    }
}

@Composable
private fun ValueLine(label: String, value: String, inverse: Boolean = false) {
    val hint = if (inverse) Color(0xFFCBE8DB) else MaterialTheme.colorScheme.onSurfaceVariant
    val ink = if (inverse) Color.White else MaterialTheme.colorScheme.onSurface
    val type = MaterialTheme.typography
    if (LocalDensity.current.fontScale > 1.25f || label.length > 16 || value.length > 28 || '\n' in value) {
        Column(Modifier.fillMaxWidth().semantics(mergeDescendants = true) {}) {
            Text(label, style = type.labelLarge, color = hint)
            Text(value, style = type.bodyLarge, color = ink, fontWeight = FontWeight.SemiBold)
        }
    } else {
        Row(Modifier.fillMaxWidth().semantics(mergeDescendants = true) {},
            horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(label, Modifier.weight(1f), style = type.bodyMedium, color = hint)
            Text(value, Modifier.weight(1.4f), style = type.bodyLarge, color = ink, fontWeight = FontWeight.SemiBold)
        }
    }
}

@Composable
private fun DecisionBar(enabled: Boolean, primary: String, secondary: String,
                        accept: () -> Unit, cancel: () -> Unit,
                        rejecting: Boolean = false, showReject: Boolean = false) {
    val red = MaterialTheme.colorScheme.error
    val strong = if (rejecting) red else forest
    val outline = if (showReject) red else forest
    Surface(color = Color.White, shadowElevation = 3.dp) {
        Row(Modifier.fillMaxWidth().padding(12.dp), horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically) {
            val button = Modifier.weight(1f).heightIn(min = 52.dp)
            val pad = PaddingValues(horizontal = 8.dp, vertical = 10.dp)
            OutlinedButton(cancel, button, enabled = enabled, contentPadding = pad, border = BorderStroke(1.dp, outline),
                colors = ButtonDefaults.outlinedButtonColors(contentColor = outline)) {
                Text(secondary, style = MaterialTheme.typography.titleSmall)
            }
            Button(accept, button, enabled = enabled, contentPadding = pad,
                colors = ButtonDefaults.buttonColors(containerColor = strong, contentColor = Color.White)) {
                Text(primary, style = MaterialTheme.typography.titleSmall)
            }
        }
    }
}

@Composable
internal fun ApprovalPanel(detail: Detail, enabled: Boolean, modifier: Modifier, choose: (Decision) -> Unit) {
    val proposal = requireNotNull(detail.approval)
    val approve = detail.commands.single { it.body.optString("action") == "approve" }
    val reject = detail.commands.single { it.body.optString("action") == "reject" }
    Column(modifier.fillMaxHeight()) {
        key(proposal) {
            Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp)) {
                Text(detail.heading, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold,
                    modifier = Modifier.semantics { heading() })
                ChangeSummary(proposal)
                detail.fields.forEach { (label, value) ->
                    Column {
                        Text(label, style = MaterialTheme.typography.labelLarge, color = forest)
                        Text(value, style = MaterialTheme.typography.bodyLarge)
                    }
                }
                detail.commands.filterNot { it === approve || it === reject }.forEach { other ->
                    OutlinedButton(onClick = { choose(other) }, enabled = enabled) { Text(other.title) }
                }
            }
        }
        DecisionBar(enabled, approve.title, reject.title, { choose(approve) }, { choose(reject) }, showReject = true)
    }
}

@Composable
internal fun ConfirmChange(detail: Detail, command: Decision, enabled: Boolean,
                           confirm: () -> Unit, cancel: () -> Unit) {
    // A floating Android window may measure taller than the usable display.
    // Bound the review to the owner's window, keeping both actions above system navigation.
    val maximum = LocalConfiguration.current.screenHeightDp.dp * 0.82f
    Dialog(onDismissRequest = cancel, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.padding(14.dp).widthIn(max = 520.dp).heightIn(max = maximum).fillMaxWidth(),
            shape = RoundedCornerShape(22.dp), color = MaterialTheme.colorScheme.background) {
            Column {
                Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()).padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(command.title + " this change?", style = MaterialTheme.typography.headlineSmall,
                        fontWeight = FontWeight.Bold, modifier = Modifier.semantics { heading() })
                    Text(detail.heading, style = MaterialTheme.typography.bodyLarge)
                    ChangeSummary(requireNotNull(detail.approval))
                }
                DecisionBar(enabled, "Confirm", "Cancel", confirm, cancel, rejecting = command.destructive)
            }
        }
    }
}
