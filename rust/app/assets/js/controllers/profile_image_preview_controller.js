import { Controller } from "@hotwired/stimulus";

// Shows the chosen picture, and shrinks it before it is sent, so that the server never has to.
const LARGEST_SIDE = 300;

export default class extends Controller {
  static targets = [
    "attachedImage",
    "previewImage",
    "placeholderImage",
    "deleteProfileImage",
    "input",
    "clearBtn",
    "uploadText",
    "changeText",
    "cameraIcon",
  ];

  clearFileInput() {
    this.inputTarget.value = null;
    this.clearBtnTarget.classList.add("hidden");
    this.placeholderImageTarget.classList.remove("hidden");
    this.attachedImageTarget.classList.add("hidden");
    this.previewImageTarget.classList.add("hidden");
    this.deleteProfileImageTarget.value = "1";
    this.uploadTextTarget.classList.remove("hidden");
    this.changeTextTarget.classList.add("hidden");
    this.changeTextTarget.setAttribute("aria-hidden", "true");
    this.uploadTextTarget.setAttribute("aria-hidden", "false");
    this.cameraIconTarget.classList.remove("!hidden");
  }

  showFileInputPreview(event) {
    const file = event.target.files[0];
    if (!file) return;

    this.placeholderImageTarget.classList.add("hidden");
    this.attachedImageTarget.classList.add("hidden");
    this.previewImageTarget.classList.remove("hidden");
    this.clearBtnTarget.classList.remove("hidden");
    this.deleteProfileImageTarget.value = "0";
    this.uploadTextTarget.classList.add("hidden");
    this.changeTextTarget.classList.remove("hidden");
    this.changeTextTarget.setAttribute("aria-hidden", "false");
    this.uploadTextTarget.setAttribute("aria-hidden", "true");
    this.cameraIconTarget.classList.add("!hidden");
    this.previewImageTarget.querySelector("img").src = URL.createObjectURL(file);
    this.#shrink(file);
  }

  async #shrink(file) {
    // A file that the browser cannot read is sent as it is, and the server decides.
    const image = await createImageBitmap(file).catch(() => null);
    if (!image) return;
    const scale = LARGEST_SIDE / Math.max(image.width, image.height);
    if (scale >= 1) return;

    const canvas = document.createElement("canvas");
    canvas.width = Math.round(image.width * scale);
    canvas.height = Math.round(image.height * scale);
    canvas.getContext("2d").drawImage(image, 0, 0, canvas.width, canvas.height);
    const blob = await new Promise((done) => canvas.toBlob(done, file.type, 0.9));
    if (!blob || this.inputTarget.files[0] !== file) return;

    const files = new DataTransfer();
    files.items.add(new File([blob], file.name, { type: blob.type }));
    this.inputTarget.files = files.files;
  }
}
