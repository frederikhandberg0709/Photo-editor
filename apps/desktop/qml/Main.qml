import QtQuick
import QtQuick.Window
import QtQuick.Layouts
import Photo.Editor

Window {
    id: root
    width: 1120
    height: 740
    minimumWidth: 720
    minimumHeight: 500
    visible: true
    title: "Photo-editor"
    color: "#121214"

    Rectangle {
        anchors.centerIn: parent
        width: Math.min(parent.width - 64, 440)
        implicitHeight: contentColumn.implicitHeight + 56
        radius: 18
        color: "#1A1A1D"
        border.width: 1
        border.color: Qt.rgba(1, 1, 1, 0.10)

        ColumnLayout {
            id: contentColumn
            anchors.fill: parent
            anchors.margins: 28
            spacing: 12

            Text {
                text: "Photo-editor"
                color: Qt.rgba(1, 1, 1, 0.94)
                font.pixelSize: 26
                font.weight: Font.DemiBold
                Layout.alignment: Qt.AlignHCenter
            }

            Text {
                text: "Desktop Shell (Qt 6 / QML)"
                color: Qt.rgba(1, 1, 1, 0.65)
                font.pixelSize: 13
                Layout.alignment: Qt.AlignHCenter
            }

            Rectangle {
                Layout.fillWidth: true
                height: 1
                color: Qt.rgba(1, 1, 1, 0.08)
                Layout.topMargin: 6
                Layout.bottomMargin: 6
            }

            RowLayout {
                Layout.alignment: Qt.AlignHCenter
                spacing: 18

                Text {
                    text: "photo-core v" + PhotoBridge.coreVersion
                    color: Qt.rgba(1, 1, 1, 0.82)
                    font.pixelSize: 12
                }

                Text {
                    text: "schema v" + PhotoBridge.schemaVersion
                    color: Qt.rgba(1, 1, 1, 0.55)
                    font.pixelSize: 12
                }

                Text {
                    text: PhotoBridge.presetCount + " presets"
                    color: Qt.rgba(1, 1, 1, 0.55)
                    font.pixelSize: 12
                }
            }
        }
    }
}
