package app.openemployee.mobile

import android.Manifest
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricPrompt
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Assignment
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.core.net.toUri
import androidx.fragment.app.FragmentActivity
import com.google.firebase.FirebaseApp
import com.google.firebase.messaging.FirebaseMessaging

internal val forest = Color(0xFF0B453A)
private val paper = Color(0xFFF5F7F3)
internal val mint = Color(0xFFC5F29B)

class MainActivity : FragmentActivity() {
    private val model: OperatorModel by viewModels()
    private val permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) {
        registerNotifications(it)
    }
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        if (savedInstanceState == null) intent?.dataString?.let(model::open)
        setContent {
            MaterialTheme(colorScheme=lightColorScheme(
                primary=forest, onPrimary=Color.White, background=paper, surface=Color.White,
                secondaryContainer=mint, onSecondaryContainer=forest, onSurface=Color(0xFF102F29),
                onSurfaceVariant=Color(0xFF405A50), error=Color(0xFF9E2D20)
            )) {
                OperatorCompanion(model, ::signIn, ::confirm, if (FirebaseApp.getApps(this).isNotEmpty()) ::alerts else null)
            }
        }
    }
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        intent.dataString?.let(model::open)
    }
    private fun signIn(pairing:Pairing) {
        val open=Intent(Intent.ACTION_VIEW,pairing.login.toUri()).addCategory(Intent.CATEGORY_BROWSABLE)
        if (open.resolveActivity(packageManager) != null) startActivity(open)
        else android.widget.Toast.makeText(this,"Install a browser to sign in.",android.widget.Toast.LENGTH_LONG).show()
    }
    private fun confirm(action:Decision) {
        val methods=BiometricManager.Authenticators.BIOMETRIC_STRONG or
            if (Build.VERSION.SDK_INT >= 30) BiometricManager.Authenticators.DEVICE_CREDENTIAL else 0
        if(BiometricManager.from(this).canAuthenticate(methods)!=BiometricManager.BIOMETRIC_SUCCESS){
            android.widget.Toast.makeText(this,"Enable secure device unlock before acting.",android.widget.Toast.LENGTH_LONG).show()
            return
        }
        val prompt=BiometricPrompt(this,ContextCompat.getMainExecutor(this),
            object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(result:BiometricPrompt.AuthenticationResult) {model.perform(action)}
            })
        val info=BiometricPrompt.PromptInfo.Builder().setTitle(action.title)
            .setSubtitle("Confirm this Work Desk action").setAllowedAuthenticators(methods)
        if(Build.VERSION.SDK_INT<30) info.setNegativeButtonText("Cancel")
        prompt.authenticate(info.build())
    }
    private fun alerts() {
        if (!model.beginAlerts()) return
        if(Build.VERSION.SDK_INT>=33) permission.launch(Manifest.permission.POST_NOTIFICATIONS)
        else registerNotifications(true)
    }
    private fun registerNotifications(granted:Boolean) {
        model.alertPermissionResult(granted) { complete ->
            FirebaseMessaging.getInstance().token.addOnCompleteListener { task ->
                complete(if (task.isSuccessful) task.result else null)
            }
        }
    }
}

@Composable
internal fun OperatorCompanion(model:OperatorModel,signIn:(Pairing)->Unit,
                               confirm:(Decision)->Unit, alerts:(()->Unit)? = null) {
    var decision by remember(model.detail, model.assignment) { mutableStateOf<Decision?>(null) }
    var account by remember { mutableStateOf(false) }
    var query by remember { mutableStateOf("") }
    val detail=model.detail
    val draft=model.assignment
    val expanded = detail != null || draft != null
    val palette=MaterialTheme.colorScheme
    LaunchedEffect(model.offline) {
        if(model.offline) {
            query = ""
            decision = null
        }
    }
    val config = androidx.compose.ui.platform.LocalConfiguration.current
    val wide = config.screenWidthDp >= 720
    val largeLabels = config.screenWidthDp / config.fontScale < 320
    if(!model.connected) {
        LaunchedEffect(Unit) { account=false; decision=null; query="" }
        Connect(model,signIn)
        return
    }
    BackHandler(enabled = expanded) { model.closeDetail() }
    Scaffold(bottomBar={
        if (!wide && largeLabels) {
            ScrollableTabRow(selectedTabIndex = model.tab.ordinal, edgePadding = 0.dp,
                containerColor = Color.White, modifier = Modifier.navigationBarsPadding()) {
                Tab.entries.forEach { tab ->
                    androidx.compose.material3.Tab(selected = model.tab == tab, onClick = { model.select(tab) },
                        icon = { TabIcon(tab) }, text = { Text(tab.label, maxLines = 1) })
                }
            }
        } else if(!wide) NavigationBar(containerColor=Color.White) {
            Tab.entries.forEach { tab ->
                NavigationBarItem(selected=model.tab==tab,
                    onClick={ model.select(tab) },icon={ TabIcon(tab) },label={ Text(tab.label) })
            }
        }
    }) { insets ->
        Row(Modifier.padding(insets).fillMaxSize()) {
            if(wide) NavigationRail(containerColor=forest,modifier=Modifier.fillMaxHeight()) {
                Spacer(Modifier.height(18.dp))
                Tab.entries.forEach { tab ->
                    NavigationRailItem(model.tab==tab,onClick={model.select(tab)},
                        icon={TabIcon(tab)}, label={Text(tab.label,color=Color.White)},
                        colors=NavigationRailItemDefaults.colors(unselectedIconColor=Color.White,
                            selectedIconColor=forest, indicatorColor=mint))
                }
            }
            Column(Modifier.fillMaxSize()){
                Row(Modifier.fillMaxWidth().padding(horizontal=16.dp,vertical=12.dp),verticalAlignment=Alignment.CenterVertically){
                    if(expanded) IconButton(onClick={model.closeDetail()}) { Icon(Icons.Outlined.Close,"Back to list") }
                    Column(Modifier.weight(1f)){
                        Text(model.company,style=MaterialTheme.typography.labelMedium,color=forest,maxLines=1)
                        Text(model.tab.label,style=MaterialTheme.typography.headlineMedium,fontWeight=FontWeight.SemiBold,
                            modifier=Modifier.semantics { heading() })
                    }
                    IconButton(enabled=!model.busy, onClick={model.refresh()}) { Icon(Icons.Outlined.Refresh,"Refresh") }
                    IconButton(enabled=!model.busy,onClick={account=true}) { Icon(Icons.Outlined.AccountCircle,"Account") }
                    DropdownMenu(expanded=account,onDismissRequest={account=false}) {
                        if(alerts!=null) DropdownMenuItem(text={Text("Enable private alerts")},onClick={account=false;alerts()})
                        DropdownMenuItem(text={Text("Disconnect")},onClick={account=false; model.disconnect()})
                    }
                }
                if(model.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                DeskNotice(model)
                Row(Modifier.fillMaxSize()) {
                    if(wide || !expanded) Column(if(wide) Modifier.widthIn(max=375.dp).weight(0.9f) else Modifier.fillMaxWidth()) {
                        if(model.tab==Tab.Work) WorkActions(model)
                        if(model.tab==Tab.Search) OutlinedTextField(value=query,onValueChange={query=it},
                            label={Text("Search company knowledge")},singleLine=true,
                            enabled=!model.offline && !model.busy,modifier=Modifier.fillMaxWidth().padding(horizontal=16.dp),
                            keyboardOptions=KeyboardOptions(imeAction=ImeAction.Search),
                            keyboardActions=KeyboardActions(onSearch={model.search(query)}),
                            trailingIcon={IconButton(enabled=!model.offline && query.isNotBlank(),onClick={model.search(query)}){
                                Icon(Icons.Outlined.Search,"Search")}})
                        if(model.entries.isEmpty() && !model.busy) Text(
                            when(model.tab) {Tab.Search -> "Search for a policy, record or reference."
                                Tab.Reviews -> "Nothing needs your attention."
                                Tab.Teams -> "No team runs to show."
                                Tab.People -> "No employees or commitments."
                                else -> "No assigned work."},
                            Modifier.padding(24.dp),color=palette.onSurfaceVariant)
                        LazyColumn(contentPadding=PaddingValues(14.dp),verticalArrangement=Arrangement.spacedBy(8.dp)) {
                            items(model.entries) { item ->
                                Surface(shape=RoundedCornerShape(14.dp),color=Color.White,
                                    modifier=Modifier.fillMaxWidth().clickable(enabled=!model.busy && !model.offline) { model.inspect(item.target) }){
                                    Column(Modifier.padding(16.dp),verticalArrangement=Arrangement.spacedBy(5.dp)){
                                        Text(item.title,style=MaterialTheme.typography.titleMedium,fontWeight=FontWeight.SemiBold)
                                        Text(item.subtitle,style=MaterialTheme.typography.bodyMedium,color=forest)
                                        if(item.meta.isNotBlank())Text(item.meta,style=MaterialTheme.typography.labelMedium,color=palette.onSurfaceVariant)
                                    }
                                }
                            }
                            if (model.hasMore && !model.offline) item {
                                TextButton(enabled=!model.busy,onClick=model::loadMore) { Text("Load more") }
                            }
                        }
                    }
                    if(wide) VerticalDivider()
                    if (draft != null) {
                        TaskEditor(model, draft, Modifier.weight(1.35f)) { decision = it }
                    } else if (detail?.approval != null) {
                        ApprovalPanel(detail, model.canAct, Modifier.weight(1.35f)) { decision = it }
                    } else if(detail != null) Column(Modifier.weight(1.35f).verticalScroll(rememberScrollState()).padding(20.dp),
                        verticalArrangement=Arrangement.spacedBy(16.dp)){
                        if (detail.employee != null) {
                            PersonPanel(detail.employee, detail, model) { decision = it }
                        } else {
                            Text(detail.heading,style=MaterialTheme.typography.headlineSmall,fontWeight=FontWeight.Bold,
                                modifier=Modifier.semantics { heading() })
                        }
                        detail.fields.forEach { (label,value) ->
                            Column {
                                Text(label,color=forest,style=MaterialTheme.typography.labelLarge)
                                Text(value,style=MaterialTheme.typography.bodyLarge)
                            }
                        }
                        if (detail.employee == null) detail.commands.forEach { action ->
                            Button(enabled=model.canAct, onClick={decision=action},
                                colors=ButtonDefaults.buttonColors(containerColor=if(action.destructive)palette.error else forest)){
                                Text(action.title)
                            }
                        }
                    } else if(wide) Box(Modifier.weight(1.35f).fillMaxHeight(),contentAlignment=Alignment.Center) {
                        Text("Select an item to see its details", color=palette.onSurfaceVariant)
                    }
                }
            }
        }
    }
    decision?.takeIf { command -> draft != null || detail?.commands?.any { it===command }==true }?.let { command ->
        if (detail?.approval != null && command.body.optString("action") in setOf("approve", "reject")) {
            ConfirmChange(detail, command, model.canAct,
                confirm = { decision = null; confirm(command) },
                cancel = { decision = null })
        } else AlertDialog(onDismissRequest={ decision=null },title={Text(command.title+"?")},
            text={Text(command.summary ?: detail?.heading.orEmpty(),Modifier.verticalScroll(rememberScrollState()))},
            confirmButton={TextButton(enabled=model.canAct,onClick={decision=null;confirm(command)}){Text("Confirm")}},
            dismissButton={TextButton(onClick={decision=null}){Text("Cancel")}})
    }
}

@Composable
private fun TabIcon(tab:Tab) {
    Icon(when(tab) {
        Tab.Work -> Icons.AutoMirrored.Outlined.Assignment
        Tab.Reviews -> Icons.Outlined.TaskAlt
        Tab.Teams -> Icons.Outlined.Hub
        Tab.Search -> Icons.Outlined.Search
        Tab.People -> Icons.Outlined.People
    },null)
}

@Composable
private fun Connect(model:OperatorModel,signIn:(Pairing)->Unit) {
    var address by remember { mutableStateOf("") }
    val focus=androidx.compose.ui.platform.LocalFocusManager.current
    fun connect() {
        focus.clearFocus()
        model.start(address)
    }
    val pairing=model.pairing
    Box(Modifier.fillMaxSize().background(Brush.verticalGradient(listOf(Color(0xFFE1F0DC),paper)))
        .safeDrawingPadding().imePadding(),contentAlignment=Alignment.Center) {
        Column(Modifier.widthIn(max=490.dp).fillMaxWidth().verticalScroll(rememberScrollState()).padding(30.dp),
            verticalArrangement=Arrangement.spacedBy(18.dp)) {
            Surface(color=Color.White,shape=RoundedCornerShape(18.dp),modifier=Modifier.size(64.dp)) {
                Box(contentAlignment=Alignment.Center) {
                    Image(painterResource(R.drawable.mark),contentDescription=null,modifier=Modifier.fillMaxSize(0.68f))
                }
            }
            Text("OpenEmployee™",fontWeight=FontWeight.Bold,style=MaterialTheme.typography.headlineLarge,color=forest)
            if(model.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            if(pairing==null) {
                Text("Sign in to your company’s Work Desk.",style=MaterialTheme.typography.titleMedium)
                OutlinedTextField(value=address,onValueChange={ address=it },singleLine=true,enabled=!model.busy,
                    label={Text("Server address")},placeholder={Text("https://work.example.com")},
                    keyboardOptions=KeyboardOptions(keyboardType=KeyboardType.Uri,imeAction=ImeAction.Go),
                    keyboardActions=KeyboardActions(onGo={connect()}),modifier=Modifier.fillMaxWidth())
                Button(enabled=!model.busy && address.isNotBlank(),onClick={connect()},
                    modifier=Modifier.fillMaxWidth().heightIn(min=52.dp)) { Text("Continue") }
            } else {
                Text("Check this code in your browser before connecting.")
                Text(pairing.challenge.take(8).uppercase(),style=MaterialTheme.typography.headlineLarge,fontWeight=FontWeight.Bold)
                Text(pairing.server,color=forest)
                Button(onClick={signIn(pairing)},modifier=Modifier.fillMaxWidth().heightIn(min=52.dp)) {Text("Open secure sign-in")}
                TextButton(onClick={model.cancelPairing()}) {Text("Use another server")}
            }
            if(model.message.isNotBlank())Text(model.message,color=MaterialTheme.colorScheme.error,
                modifier=Modifier.semantics {liveRegion=LiveRegionMode.Polite})
        }
    }
}
