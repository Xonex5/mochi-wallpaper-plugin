import QtQuick
import Quickshell.Widgets
import qs.island

// The control center's card: what the focused screen shows, as big as the
// card, with its name and kind, and the controls under them. Clicking the
// card opens the library page; the buttons don't.
Item {
    id: root

    property var payload: null
    readonly property var current: payload?.current ?? null
    readonly property bool available: payload?.available ?? false
    readonly property bool animated: payload?.animated ?? false
    readonly property bool paused: payload?.paused ?? false
    readonly property bool muted: payload?.muted ?? true
    readonly property bool favourite: current?.favourite ?? false
    readonly property var outputs: payload?.outputs ?? []
    readonly property bool hidden: payload === null

    implicitWidth: 360
    implicitHeight: 153

    // The picture, cropped to the card's height at the screen's shape.
    Item {
        id: art

        anchors.left: parent.left
        anchors.verticalCenter: parent.verticalCenter
        width: Math.min(root.height * 16 / 9, root.width * 0.52)
        height: root.height

        Rectangle {
            anchors.fill: parent
            radius: Theme.radiusMedium
            color: Theme.raised
        }

        Symbol {
            anchors.centerIn: parent
            visible: picture.status !== Image.Ready
            name: "wallpaper"
            size: 28
            color: Theme.muted
        }

        ClippingRectangle {
            anchors.fill: parent
            radius: Theme.radiusMedium
            color: "transparent"

            Image {
                id: picture

                anchors.fill: parent
                source: root.current?.thumb ? `file://${root.current.thumb}` : ""
                sourceSize.width: art.width * 2
                sourceSize.height: art.height * 2
                fillMode: Image.PreserveAspectCrop
                asynchronous: true
                cache: false
                opacity: status === Image.Ready ? 1 : 0

                Behavior on opacity {
                    NumberAnimation {
                        duration: Theme.fast
                    }
                }
            }
        }

        // What kind it is, over the picture's corner.
        Rectangle {
            visible: (root.current?.label ?? "") !== ""
            anchors.left: parent.left
            anchors.bottom: parent.bottom
            anchors.margins: Theme.spaceSmall
            width: kind.implicitWidth + 12
            height: 20
            radius: height / 2
            color: "#b3000000"

            Text {
                id: kind

                anchors.centerIn: parent
                text: root.current?.label ?? ""
                color: "#ffffff"
                font.pixelSize: Theme.textCaption
                font.family: Theme.fontFamily
                font.weight: Theme.weightLabel
            }
        }
    }

    Item {
        anchors.left: art.right
        anchors.leftMargin: Theme.spaceLarge
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: parent.bottom

        Column {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            spacing: 2

            Text {
                width: parent.width
                text: root.available ? (root.current?.name ?? "Nothing applied") : "Skwd isn't running"
                wrapMode: Text.Wrap
                maximumLineCount: 2
                elide: Text.ElideRight
                color: Theme.foreground
                font.pixelSize: Theme.textTitle
                font.family: Theme.fontFamily
                font.weight: Theme.weightTitle
            }

            Text {
                width: parent.width
                visible: text !== ""
                text: {
                    if (!root.available)
                        return root.payload?.problem ?? "";
                    // Several screens: say whether they agree.
                    if (root.outputs.length > 1)
                        return root.payload?.same ? `On ${root.outputs.length} screens` : `On ${root.current?.output ?? ""}, others differ`;
                    return root.current?.size ?? "";
                }
                elide: Text.ElideRight
                color: Theme.muted
                font.pixelSize: Theme.textBody
                font.family: Theme.fontFamily
            }
        }

        // The controls, in two rows so they fit beside the picture.
        Column {
            anchors.left: parent.left
            anchors.bottom: parent.bottom
            spacing: 0
            visible: root.available

            Row {
                spacing: 0

                IconButton {
                    icon: "previous"
                    size: 18
                    onClicked: Daemon.command("skwd", "back", [])
                }

                IconButton {
                    icon: "shuffle"
                    size: 18
                    onClicked: Daemon.command("skwd", "random", [])
                }

                IconButton {
                    icon: "next"
                    size: 18
                    onClicked: Daemon.command("skwd", "forward", [])
                }
            }

            Row {
                spacing: 0

                IconButton {
                    visible: root.animated
                    icon: root.paused ? "play" : "pause"
                    size: 18
                    onClicked: Daemon.command("skwd", "toggle", [])
                }

                IconButton {
                    visible: root.animated
                    icon: root.muted ? "volume-muted" : "volume"
                    size: 18
                    onClicked: Daemon.command("skwd", "toggle-mute", [])
                }

                IconButton {
                    icon: "favorite"
                    size: 18
                    tone: root.favourite ? "accent" : "ghost"
                    // The wallpaper the card shows, even if the focus just moved.
                    onClicked: Daemon.command("skwd", "favourite", root.current?.key ? [root.current.key] : [])
                }

                IconButton {
                    icon: "photo_library"
                    size: 18
                    onClicked: {
                        Daemon.command("control-center", "close", []);
                        Daemon.command("skwd", "picker", []);
                    }
                }
            }
        }
    }
}
