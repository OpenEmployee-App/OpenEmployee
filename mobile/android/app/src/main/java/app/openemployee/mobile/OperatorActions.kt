package app.openemployee.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowForward
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp

@Composable
internal fun DeskNotice(model: OperatorModel) {
    if (model.offline) {
        Surface(color = Color(0xFFF8EED9), contentColor = Color(0xFF5D420D),
            shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 5.dp)) {
            Row(Modifier.padding(start = 14.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(Icons.Outlined.WifiOff, null)
                Text(model.offlineStatus, style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.weight(1f).padding(10.dp).semantics { liveRegion = LiveRegionMode.Polite })
                TextButton(enabled = !model.busy, onClick = model::refresh) { Text("Reconnect") }
            }
        }
    }
    if (model.message.isBlank()) return
    val error = model.messageError
    val palette = MaterialTheme.colorScheme
    Surface(color = if (error) palette.errorContainer else Color(0xFFDFF4D5),
        contentColor = if (error) palette.onErrorContainer else forest,
        shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 5.dp)) {
        Column {
            Row(Modifier.padding(start = 14.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(if (error) Icons.Outlined.Info else Icons.Outlined.CheckCircle, null)
                Text(model.message, style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.weight(1f).padding(10.dp).semantics { liveRegion = LiveRegionMode.Polite })
                IconButton(onClick = model::dismissNotice) {
                    Icon(Icons.Outlined.Close, "Dismiss notice")
                }
            }
            val target = model.messageTarget
            if (target != null) TextButton(onClick = { model.viewTask(target) }) { Text("View task") }
            else if (error && !model.offline) TextButton(enabled = !model.busy, onClick = model::refresh) {
                Text("Refresh work")
            }
        }
    }
}

@Composable
internal fun WorkActions(model: OperatorModel) {
    if (model.offline || model.assignment != null) return
    val confirmed = model.assignedTask
    if (confirmed != null && model.entries.none { it.target == confirmed }) {
        TextButton(enabled = !model.busy, onClick = { model.viewTask(confirmed) },
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp).heightIn(min = 48.dp)) {
            Text("Open assigned task")
            Spacer(Modifier.width(8.dp))
            Icon(Icons.AutoMirrored.Outlined.ArrowForward, null)
        }
    }
    if (model.pendingAssignment != null) {
        Text(if (model.assignmentNotFound)
            "No matching task yet. Check Work before assigning again. A delayed assignment may still arrive."
            else "Assignment unconfirmed. Check its status before assigning more work.",
            style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(horizontal = 18.dp))
        OutlinedButton(enabled = !model.busy, onClick = model::refresh,
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp).heightIn(min = 48.dp)) {
            Icon(Icons.Outlined.Refresh, null)
            Spacer(Modifier.width(8.dp))
            Text("Check pending assignment")
        }
        if (model.assignmentNotFound) TextButton(enabled = model.canAct, onClick = model::acknowledgeMissingAssignment,
            modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp)) {
            Text("I checked Work")
        }
    } else if (model.assignable.isNotEmpty()) {
        Button(enabled = model.canAssign, onClick = { model.newTask() },
            colors = ButtonDefaults.buttonColors(containerColor = forest),
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp).heightIn(min = 50.dp)) {
            Icon(Icons.Outlined.Add, null)
            Spacer(Modifier.width(8.dp))
            Text("New task")
        }
    }
}

@Composable
internal fun TaskEditor(model: OperatorModel, draft: Assignment, modifier: Modifier, review: (Decision) -> Unit) {
    val focus = LocalFocusManager.current
    var choosing by remember { mutableStateOf(false) }
    val person = draft.assignee
    val error = draft.problem
    Column(modifier.imePadding().verticalScroll(rememberScrollState()).padding(18.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Text("New task", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold,
            modifier = Modifier.semantics { heading() })
        Text("Assign to", style = MaterialTheme.typography.labelLarge, color = forest)
        Box {
            Surface(color = Color.White, shape = RoundedCornerShape(14.dp),
                modifier = Modifier.fillMaxWidth().clickable(role = Role.Button, onClickLabel = "Choose employee") {
                    focus.clearFocus()
                    choosing = true
                }) {
                Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Icon(Icons.Outlined.Person, null, tint = forest)
                    Column(Modifier.weight(1f)) {
                        Text(person?.name ?: "Choose employee", fontWeight = FontWeight.SemiBold)
                        if (person != null) Text(person.role, style = MaterialTheme.typography.bodySmall)
                    }
                    Icon(Icons.Outlined.ExpandMore, null, tint = forest)
                }
            }
            DropdownMenu(expanded = choosing, onDismissRequest = { choosing = false }) {
                model.assignable.forEach { employee ->
                    DropdownMenuItem(text = {
                        Column {
                            Text(employee.name, fontWeight = FontWeight.SemiBold)
                            Text(employee.role, style = MaterialTheme.typography.bodySmall)
                        }
                    }, onClick = {
                        model.editTask(draft.copy(assignee = employee))
                        choosing = false
                    })
                }
            }
        }
        OutlinedTextField(value = draft.title, onValueChange = { model.editTask(draft.copy(title = it)) },
            label = { Text("Task title") }, singleLine = true, modifier = Modifier.fillMaxWidth(),
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Next))
        OutlinedTextField(value = draft.instructions,
            onValueChange = { model.editTask(draft.copy(instructions = it)) },
            label = { Text("Instructions") }, minLines = 4, maxLines = 8, modifier = Modifier.fillMaxWidth())
        if (error != null && (error.startsWith("Shorten") || error.startsWith("Remove"))) Text(error, color = MaterialTheme.colorScheme.error,
            modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
        Text("Describe the outcome, deadline and anything that needs your approval.",
            style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Button(enabled = model.canAssign && error == null, onClick = {
            focus.clearFocus()
            model.reviewTask()?.let(review)
        }, modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
            colors = ButtonDefaults.buttonColors(containerColor = forest)) {
            Text("Review task")
            Spacer(Modifier.width(8.dp))
            Icon(Icons.AutoMirrored.Outlined.ArrowForward, null)
        }
        TextButton(onClick = model::closeDetail, modifier = Modifier.align(Alignment.CenterHorizontally)) {
            Text("Discard task")
        }
    }
}

@Composable
internal fun PersonPanel(person: Employee, detail: Detail, model: OperatorModel, decide: (Decision) -> Unit) {
    Column(Modifier.fillMaxWidth().background(
        Brush.linearGradient(listOf(forest, Color(0xFF1A5B48))), RoundedCornerShape(20.dp)).padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Box(Modifier.size(44.dp).background(mint, CircleShape), contentAlignment = Alignment.Center) {
                Text(person.name.take(1).uppercase(), color = forest, style = MaterialTheme.typography.titleLarge)
            }
            Column(Modifier.weight(1f)) {
                Text(person.name, style = MaterialTheme.typography.headlineSmall, color = Color.White,
                    fontWeight = FontWeight.Bold, modifier = Modifier.semantics { heading() })
                Text(person.role, style = MaterialTheme.typography.bodyMedium, color = Color.White)
            }
        }
        HorizontalDivider(color = Color.White.copy(alpha = .25f))
        Text(person.status + "  /  " + person.mode, color = mint, fontWeight = FontWeight.SemiBold)
    }
    if (person.assignmentRevision != null && model.pendingAssignment == null) {
        Button(onClick = { model.newTask(person) }, enabled = model.canAssign,
            modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
            colors = ButtonDefaults.buttonColors(containerColor = forest)) {
            Icon(Icons.Outlined.Add, null)
            Spacer(Modifier.width(8.dp))
            Text("Assign task")
        }
    }
    person.control?.let { action ->
        OutlinedButton(onClick = { decide(action) }, enabled = model.canAct,
            modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp)) {
            Icon(if (action.destructive) Icons.Outlined.Pause else Icons.Outlined.PlayArrow, null)
            Spacer(Modifier.width(8.dp))
            Text(action.title)
        }
    }
    Text("Recent work", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
        modifier = Modifier.semantics { heading() })
    if (detail.tasks.isEmpty()) Text("No tasks to show.", color = MaterialTheme.colorScheme.onSurfaceVariant)
    detail.tasks.forEach { task ->
        Surface(color = Color.White, shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth().clickable(role = Role.Button, onClickLabel = "Open task",
                enabled = !model.busy && !model.offline) { model.viewTask(task.target) }) {
            Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(task.title, fontWeight = FontWeight.SemiBold)
                    Text(listOf(task.subtitle, task.meta).filter { it.isNotBlank() }.joinToString("  /  "),
                        style = MaterialTheme.typography.bodySmall, color = forest)
                }
                Icon(Icons.AutoMirrored.Outlined.ArrowForward, null)
            }
        }
    }
    Text("Employee ID", style = MaterialTheme.typography.labelMedium, color = forest)
    Text(person.id, style = MaterialTheme.typography.bodySmall)
}
