/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

// https://drafts.csswg.org/css-font-loading/#fontfacesetloadevent
dictionary FontFaceSetLoadEventInit : EventInit {
  sequence<FontFace> fontfaces = [];
};

[Exposed=(Window,Worker), Func="FontFace::is_exposed"]
interface FontFaceSetLoadEvent : Event {
  constructor(DOMString type, optional FontFaceSetLoadEventInit eventInitDict = {});
  // WebIDL needs to support FrozenArray & SameObject
  // [SameObject] readonly attribute FrozenArray<FontFace> fontfaces;
  readonly attribute any fontfaces;
};

enum FontFaceSetLoadStatus { "loading" , "loaded" };

// https://drafts.csswg.org/css-font-loading/#FontFaceSet-interface
[Exposed=(Window,Worker)]
interface FontFaceSet : EventTarget {
  // constructor(sequence<FontFace> initialFaces);

  [Func="FontFace::is_exposed"]
  setlike<FontFace>;
  [Func="FontFace::is_exposed", Throws]
  FontFaceSet add(FontFace font);
  [Func="FontFace::is_exposed"]
  boolean delete(FontFace font);
  [Func="FontFace::is_exposed"]
  undefined clear();

  // events for when loading state changes
  [Func="FontFace::is_exposed"]
  attribute EventHandler onloading;
  [Func="FontFace::is_exposed"]
  attribute EventHandler onloadingdone;
  [Func="FontFace::is_exposed"]
  attribute EventHandler onloadingerror;

  // check and start loads if appropriate
  // and fulfill promise when all loads complete
  [Func="FontFace::is_exposed"]
  Promise<sequence<FontFace>> load(DOMString font, optional DOMString text = " ");

  // return whether all fonts in the fontlist are loaded
  // (does not initiate load if not available)
  [Func="FontFace::is_exposed",Throws]
  boolean check(DOMString font, optional DOMString text = " ");

  // async notification that font loading and layout operations are done
  readonly attribute Promise<FontFaceSet> ready;

  // loading state, "loading" while one or more fonts loading, "loaded" otherwise
  [Func="FontFace::is_exposed"]
  readonly attribute FontFaceSetLoadStatus status;
};
