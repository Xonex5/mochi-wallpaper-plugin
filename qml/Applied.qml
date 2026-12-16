import QtQuick
import Quickshell.Widgets
import qs.island

// The island's word when the wallpaper changes: the picture, small, its name
// and kind, and the screen when only one changed.
Item {
    id: root

    property var payload: ({})

    implicitWidth: Math.min(row.implicitWidth, 420) + Theme.padding * 2
    implicitHeight: 40

    Row {
        id: row

        anchors.centerIn: parent
        spacing: Theme.spaceSmall

        ClippingRectangle {
            anchors.verticalCenter: parent.verticalCenter
            width: 44
            height: 26
            radius: 6
            color: Theme.raised

            Image {
                anchors.fill: parent
                source: root.payload.thumb ? `file://${root.payload.thumb}` : ""
                sourceSize.width: 88
                sourceSize.height: 52
                fillMode: Image.PreserveAspectCrop
                asynchronous: true
            }
        }

        Text {
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, 420 - 44 - details.implicitWidth - row.spacing * 2)
            text: root.payload.name ?? ""
            elide: Text.ElideRight
            color: Theme.foreground
            font.pixelSize: Theme.textBody
            font.family: Theme.fontFamily
            font.weight: Theme.weightTitle
        }

        Text {
            id: details

            anchors.verticalCenter: parent.verticalCenter
            visible: text !== ""
            text: [root.payload.label, root.payload.screens].filter(part => part).join(" · ")
            color: Theme.muted
            font.pixelSize: Theme.textCaption
            font.family: Theme.fontFamily
        }
    }
}
