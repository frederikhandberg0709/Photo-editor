package org.photoeditor

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import org.photoeditor.ffi.PhotoController
import org.photoeditor.ffi.photoCoreVersion
import java.io.File

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()

        val dataDir = File(filesDir, "photo-editor").apply { mkdirs() }
        setContent {
            PhotoEditorShell(dataDir = dataDir.absolutePath)
        }
    }
}

@Composable
private fun PhotoEditorShell(dataDir: String) {
    val statusText = remember(dataDir) {
        runCatching {
            PhotoController(dataDir).use { controller ->
                val summary = controller.workspaceSummary()
                val presets = controller.exportPresets()
                "photo-core v${summary.coreVersion}  ·  schema v${summary.schemaVersion}  ·  ${presets.size} presets"
            }
        }.getOrElse {
            "photo-core v${photoCoreVersion()}"
        }
    }

    MaterialTheme(
        colorScheme = darkColorScheme(
            background = Color(0xFF121214),
            surface = Color(0xFF1A1A1D),
        )
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color(0xFF121214))
                .padding(24.dp),
            contentAlignment = Alignment.Center,
        ) {
            Surface(
                modifier = Modifier.widthIn(max = 440.dp),
                shape = RoundedCornerShape(20.dp),
                color = Color(0xFF1A1A1D),
                border = BorderStroke(1.dp, Color.White.copy(alpha = 0.10f)),
            ) {
                Column(
                    modifier = Modifier.padding(28.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Text(
                        text = "Photo-editor",
                        color = Color.White.copy(alpha = 0.94f),
                        fontSize = 26.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "Android Shell (Jetpack Compose · Material 3)",
                        color = Color.White.copy(alpha = 0.65f),
                        fontSize = 13.sp,
                        textAlign = TextAlign.Center,
                    )
                    HorizontalDivider(
                        modifier = Modifier.padding(vertical = 4.dp),
                        color = Color.White.copy(alpha = 0.08f),
                    )
                    Text(
                        text = statusText,
                        color = Color.White.copy(alpha = 0.84f),
                        fontSize = 13.sp,
                        textAlign = TextAlign.Center,
                    )
                }
            }
        }
    }
}
