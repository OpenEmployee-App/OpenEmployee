package app.openemployee.mobile

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.net.toUri
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import kotlinx.coroutines.flow.MutableSharedFlow

class PrivateAlerts : FirebaseMessagingService() {
    internal companion object {
        val changes = MutableSharedFlow<String>(extraBufferCapacity = 1)

        fun deliver(context: Context, message: RemoteMessage) {
            if (Build.VERSION.SDK_INT >= 33 &&
                context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) return
            val uri = message.data["link"] ?: return
            val route = Target.parse(uri) ?: return
            val notifications = context.getSystemService(NotificationManager::class.java)
            notifications.createNotificationChannel(NotificationChannel("work", "Work Desk", NotificationManager.IMPORTANCE_DEFAULT))
            val intent = Intent(context, MainActivity::class.java).setData(uri.toUri())
            val open = PendingIntent.getActivity(context, 0, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
            val note = NotificationCompat.Builder(context,"work").setSmallIcon(R.drawable.mark_silhouette)
                .setContentTitle("OpenEmployee").setContentText("An item needs your attention.")
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE).setContentIntent(open).setAutoCancel(true).build()
            notifications.notify(route.id.hashCode(),note)
        }
    }

    override fun onNewToken(token: String) {
        changes.tryEmit(token)
    }

    override fun onMessageReceived(message: RemoteMessage) = deliver(this,message)
}
