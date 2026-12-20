/* ==========================================================================
   RustDrive — interactions & GSAP motion
   ========================================================================== */

(function () {
  'use strict';

  var doc = document;
  var root = doc.documentElement;
  var hasGsap = typeof window.gsap !== 'undefined';
  var hasScrollTrigger = hasGsap && typeof window.ScrollTrigger !== 'undefined';
  var finePointer = window.matchMedia('(pointer: fine)').matches;
  var clamp = function (min, max, value) {
    return Math.min(max, Math.max(min, value));
  };

  if (hasGsap && hasScrollTrigger) {
    window.gsap.registerPlugin(window.ScrollTrigger);
  }
  if (!hasGsap) {
    root.classList.add('gsap-off');
  }

  /* ---------- footer year ---------- */
  var yearEl = doc.getElementById('year');
  if (yearEl) {
    yearEl.textContent = String(new Date().getFullYear());
  }

  /* ---------- header state + scroll progress ---------- */
  var header = doc.getElementById('site-header');
  var progressBar = doc.querySelector('.scroll-progress span');
  var scrollQueued = false;

  function updateScrollUi() {
    scrollQueued = false;
    var y = window.scrollY || window.pageYOffset || 0;
    if (header) {
      header.classList.toggle('is-scrolled', y > 24);
    }
    if (progressBar) {
      var max = doc.documentElement.scrollHeight - window.innerHeight;
      var p = max > 0 ? clamp(0, 1, y / max) : 0;
      progressBar.style.setProperty('--p', p.toFixed(4));
    }
  }

  function queueScrollUi() {
    if (scrollQueued) return;
    scrollQueued = true;
    window.requestAnimationFrame(updateScrollUi);
  }

  window.addEventListener('scroll', queueScrollUi, { passive: true });
  window.addEventListener('resize', queueScrollUi);
  updateScrollUi();

  /* ---------- mobile navigation ---------- */
  var navToggle = doc.querySelector('.nav-toggle');
  var siteNav = doc.getElementById('site-nav');

  function setMenu(open) {
    if (!navToggle || !siteNav) return;
    siteNav.classList.toggle('is-open', open);
    navToggle.setAttribute('aria-expanded', open ? 'true' : 'false');
    navToggle.setAttribute('aria-label', open ? 'Close menu' : 'Open menu');
  }

  if (navToggle && siteNav) {
    navToggle.addEventListener('click', function () {
      setMenu(!siteNav.classList.contains('is-open'));
    });
    siteNav.addEventListener('click', function (event) {
      if (event.target.closest && event.target.closest('a')) {
        setMenu(false);
      }
    });
    doc.addEventListener('click', function (event) {
      if (!siteNav.classList.contains('is-open')) return;
      if (siteNav.contains(event.target) || navToggle.contains(event.target)) return;
      setMenu(false);
    });
    doc.addEventListener('keydown', function (event) {
      if (event.key === 'Escape' && siteNav.classList.contains('is-open')) {
        setMenu(false);
        navToggle.focus();
      }
    });
    window.addEventListener('resize', function () {
      if (window.innerWidth > 900 && siteNav.classList.contains('is-open')) {
        setMenu(false);
      }
    });
  }

  /* ---------- FAQ (vanilla fallback when GSAP is missing) ---------- */
  var faqItems = Array.prototype.slice.call(doc.querySelectorAll('.faq-item'));

  function setFaqAria(item, open) {
    var button = item.querySelector('.faq-q');
    var panel = item.querySelector('.faq-a');
    if (button) button.setAttribute('aria-expanded', open ? 'true' : 'false');
    if (!panel) return;
    if (open) {
      panel.removeAttribute('aria-hidden');
      panel.removeAttribute('inert');
    } else {
      panel.setAttribute('aria-hidden', 'true');
      panel.setAttribute('inert', '');
    }
  }

  function initFaqFallback() {
    faqItems.forEach(function (item) {
      var button = item.querySelector('.faq-q');
      if (!button) return;
      setFaqAria(item, item.classList.contains('is-open'));
      button.addEventListener('click', function () {
        var willOpen = !item.classList.contains('is-open');
        faqItems.forEach(function (other) {
          other.classList.remove('is-open');
          setFaqAria(other, false);
        });
        if (willOpen) {
          item.classList.add('is-open');
          setFaqAria(item, true);
        }
      });
    });
  }

  if (!hasGsap) {
    initFaqFallback();
    return;
  }

  var gsap = window.gsap;
  var ScrollTrigger = window.ScrollTrigger;
  var hasST = hasScrollTrigger;

  // Keep timeline motion tied to real time even when frames are sparse
  // (throttled preview tabs, heavy WebGL, slow devices).
  gsap.ticker.lagSmoothing(0);
  var reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  var motionScale = reduced ? 0.55 : 1;

  /* ====================================================================== */
  /*  GSAP timeline: hook ("4.2 MB -> inf bytes")                           */
  /* ====================================================================== */

  var rollEl = doc.querySelector('[data-roll]');
  var hook = doc.querySelector('.hook');

  if (rollEl && hasST) {
    var runits = ['B', 'KB', 'MB', 'GB', 'TB', 'PB', '∞'];
    rollEl.textContent = runits[0];

    var hookTl = gsap.timeline({ paused: true, defaults: { ease: 'power3.out' } });
    hookTl
      .to('.hook-arrow i', { scaleX: 1, duration: 0.9, ease: 'power3.inOut' }, 0);

    for (var ui = 1; ui < runits.length; ui++) {
      (function (index) {
        hookTl.add(function () {
          rollEl.textContent = runits[index];
          gsap.fromTo(
            rollEl,
            { y: 15, autoAlpha: 0 },
            { y: 0, autoAlpha: 1, duration: 0.3, ease: 'power3.out' }
          );
        }, 0.38 + index * 0.16);
      })(ui);
    }

    hookTl.to(
      rollEl,
      { scale: 1.14, duration: 0.22, yoyo: true, repeat: 1, ease: 'power2.out' },
      0.38 + runits.length * 0.16 + 0.02
    );

    ScrollTrigger.create({
      trigger: hook,
      start: 'top 88%',
      once: true,
      onEnter: function () {
        hookTl.play();
      }
    });
  } else if (rollEl) {
    rollEl.textContent = '∞';
  }

  /* ====================================================================== */
  /*  GSAP: hero intro, tilt, floating chips                                */
  /* ====================================================================== */

  var intro = gsap.timeline({ defaults: { ease: 'power4.out' }, delay: 0.06 });

  intro
    .fromTo(
      '.hero-title .line > span',
      { yPercent: 112, y: 0 },
      { yPercent: 0, duration: 1.3 * motionScale, stagger: 0.09 * motionScale },
      0
    )
    .fromTo(
      '.hero-bottom',
      { autoAlpha: 0, y: 20 },
      { autoAlpha: 1, y: 0, duration: 1, ease: 'power3.out' },
      0.42
    )
    .fromTo(
      '.shot-frame',
      { autoAlpha: 0, y: 70, scale: 0.965 },
      { autoAlpha: 1, y: 0, scale: 1, duration: 1.4, ease: 'power3.out' },
      0.55
    )
    .fromTo(
      '.hero-shot figcaption',
      { autoAlpha: 0, y: 10 },
      { autoAlpha: 1, y: 0, duration: 0.8, ease: 'power3.out' },
      0.85
    );

  var frame = doc.querySelector('[data-tilt]');
  if (frame && finePointer) {
    var tiltWrap = frame.closest('.hero-shot') || frame.parentElement;
    var rotX = gsap.quickTo(frame, 'rotationX', { duration: 0.65, ease: 'power3.out' });
    var rotY = gsap.quickTo(frame, 'rotationY', { duration: 0.65, ease: 'power3.out' });

    tiltWrap.addEventListener('pointermove', function (event) {
      if (event.pointerType && event.pointerType !== 'mouse') return;
      var rect = frame.getBoundingClientRect();
      var px = (event.clientX - rect.left) / rect.width - 0.5;
      var py = (event.clientY - rect.top) / rect.height - 0.5;
      rotY(clamp(-1, 1, px * 2) * 4.5);
      rotX(clamp(-1, 1, -py * 2) * 3.6);
    });

    tiltWrap.addEventListener('pointerleave', function () {
      rotX(0);
      rotY(0);
    });
  }

  /* ====================================================================== */
  /*  GSAP: scroll reveals                                                  */
  /* ====================================================================== */

  if (hasST) {
    var revealEls = gsap.utils.toArray('.reveal');
    if (revealEls.length) {
      gsap.set(revealEls, { opacity: 0, y: 30 });

      ScrollTrigger.batch(revealEls, {
        start: 'top 90%',
        once: true,
        onEnter: function (batch) {
          gsap.to(batch, {
            opacity: 1,
            y: 0,
            duration: 0.95 * motionScale,
            stagger: 0.085,
            ease: 'power3.out',
            overwrite: true
          });
        }
      });

      // safety: anything already scrolled past or stuck never stays hidden
      ScrollTrigger.create({
        trigger: '.site-footer',
        start: 'top bottom',
        once: true,
        onEnter: function () {
          gsap.to(revealEls, {
            opacity: 1,
            y: 0,
            duration: 0.6,
            stagger: 0.03,
            ease: 'power2.out',
            overwrite: true
          });
        }
      });
    }

    /* section headings */
    gsap.utils.toArray('.section-head').forEach(function (head) {
      var bits = [];
      head.querySelectorAll('.eyebrow, h2').forEach(function (el) {
        bits.push(el);
      });
      Array.prototype.forEach.call(head.children, function (child) {
        if (child.tagName === 'P' && !child.classList.contains('eyebrow')) bits.push(child);
      });
      if (!bits.length) return;

      gsap.fromTo(
        bits,
        { opacity: 0, y: 26 },
        {
          opacity: 1,
          y: 0,
          duration: 1 * motionScale,
          stagger: 0.09,
          ease: 'power3.out',
          scrollTrigger: {
            trigger: head,
            start: 'top 88%',
            once: true
          }
        }
      );
    });

    /* stats counters */
    doc.querySelectorAll('[data-count]').forEach(function (el) {
      var target = parseFloat(el.getAttribute('data-count'));
      var decimals = parseInt(el.getAttribute('data-decimals') || '0', 10);
      if (isNaN(target)) return;
      el.textContent = (0).toFixed(decimals);

      var counter = { value: 0 };
      ScrollTrigger.create({
        trigger: el,
        start: 'top 90%',
        once: true,
        onEnter: function () {
          if (target === 0) {
            el.textContent = '0';
            return;
          }
          gsap.to(counter, {
            value: target,
            duration: 1.7,
            ease: 'power3.out',
            onUpdate: function () {
              el.textContent = counter.value.toFixed(decimals);
            },
            onComplete: function () {
              el.textContent = target.toFixed(decimals);
            }
          });
        }
      });
    });

    /* step numbers pop */
    gsap.utils.toArray('.step-num').forEach(function (chip) {
      gsap.from(chip, {
        scale: 0.65,
        opacity: 0,
        duration: 0.6,
        ease: 'back.out(2.2)',
        scrollTrigger: {
          trigger: chip,
          start: 'top 92%',
          once: true
        }
      });
    });

    /* hero-shot glow breathing */
    gsap.to('.shot-glow', {
      opacity: 0.72,
      scale: 1.06,
      duration: 5,
      ease: 'sine.inOut',
      yoyo: true,
      repeat: -1
    });

    /* footer wordmark drift */
    var footerMark = doc.querySelector('.footer-mark');
    if (footerMark) {
      gsap.fromTo(
        footerMark,
        { yPercent: 24 },
        {
          yPercent: -6,
          ease: 'none',
          scrollTrigger: {
            trigger: '.site-footer',
            start: 'top bottom',
            end: 'bottom bottom',
            scrub: true
          }
        }
      );
    }
  }

  /* ====================================================================== */
  /*  GSAP: ticker with scroll-velocity boost                               */
  /* ====================================================================== */

  var track = doc.querySelector('.ticker-track');
  if (track && hasST) {
    gsap.set(track, { xPercent: 0 });
    var tickerTween = gsap.to(track, {
      xPercent: -50,
      duration: 30,
      ease: 'none',
      repeat: -1
    });

    ScrollTrigger.create({
      onUpdate: function (self) {
        var velocity = Math.abs(self.getVelocity());
        var boost = 1 + clamp(0, 3.4, velocity / 1300);
        if (boost > tickerTween.timeScale()) {
          tickerTween.timeScale(boost);
        }
      }
    });

    gsap.ticker.add(function () {
      var ts = tickerTween.timeScale();
      if (ts > 1.001) {
        tickerTween.timeScale(ts + (1 - ts) * 0.045);
      }
    });
  }

  /* ====================================================================== */
  /*  GSAP: mock explorer upload + list                                     */
  /* ====================================================================== */

  var mock = doc.querySelector('.mock');
  if (mock && hasST) {
    gsap.set('.mock-list li', { autoAlpha: 0, x: 14 });

    ScrollTrigger.create({
      trigger: mock,
      start: 'top 82%',
      once: true,
      onEnter: function () {
        gsap.to('.mock-list li', {
          autoAlpha: 1,
          x: 0,
          duration: 0.5,
          stagger: 0.09,
          ease: 'power2.out'
        });
        var bar = mock.querySelector('.mock-progress i');
        if (bar) {
          gsap.fromTo(
            bar,
            { width: '10%' },
            {
              width: '100%',
              duration: 3.6,
              ease: 'power1.inOut',
              repeat: -1,
              yoyo: true,
              repeatDelay: 0.6
            }
          );
        }
      }
    });
  }

  /* ====================================================================== */
  /*  GSAP: FAQ accordion                                                   */
  /* ====================================================================== */

  function initFaqGsap() {
    faqItems.forEach(function (item) {
      var button = item.querySelector('.faq-q');
      var panel = item.querySelector('.faq-a');
      if (!button || !panel) return;

      setFaqAria(item, false);
      gsap.set(panel, { height: 0 });

      button.addEventListener('click', function () {
        var isOpen = item.classList.contains('is-open');

        faqItems.forEach(function (other) {
          if (other !== item && other.classList.contains('is-open')) {
            other.classList.remove('is-open');
            setFaqAria(other, false);
            gsap.to(other.querySelector('.faq-a'), {
              height: 0,
              duration: 0.5,
              ease: 'power3.inOut',
              overwrite: true
            });
          }
        });

        if (isOpen) {
          item.classList.remove('is-open');
          setFaqAria(item, false);
          gsap.to(panel, {
            height: 0,
            duration: 0.5,
            ease: 'power3.inOut',
            overwrite: true,
            onComplete: function () {
              if (hasST) ScrollTrigger.refresh();
            }
          });
        } else {
          item.classList.add('is-open');
          setFaqAria(item, true);
          gsap.to(panel, {
            height: 'auto',
            duration: 0.55,
            ease: 'power3.out',
            overwrite: true,
            onComplete: function () {
              if (hasST) ScrollTrigger.refresh();
            }
          });
          gsap.fromTo(
            panel.querySelectorAll('.faq-a-inner p'),
            { autoAlpha: 0, y: 10 },
            { autoAlpha: 1, y: 0, duration: 0.45, ease: 'power2.out', delay: 0.12 }
          );
        }
      });
    });
  }

  initFaqGsap();

  /* ====================================================================== */
  /*  GSAP: spotlight, magnetic buttons, cursor glow                        */
  /* ====================================================================== */

  if (finePointer) {
    doc.querySelectorAll('.card, .download-card').forEach(function (panel) {
      panel.addEventListener('pointermove', function (event) {
        if (event.pointerType && event.pointerType !== 'mouse') return;
        var rect = panel.getBoundingClientRect();
        var mx = ((event.clientX - rect.left) / rect.width) * 100;
        var my = ((event.clientY - rect.top) / rect.height) * 100;
        panel.style.setProperty('--mx', mx.toFixed(1) + '%');
        panel.style.setProperty('--my', my.toFixed(1) + '%');
      });
    });

    doc.querySelectorAll('.btn').forEach(function (button) {
      var xTo = gsap.quickTo(button, 'x', { duration: 0.55, ease: 'power3.out' });
      var yTo = gsap.quickTo(button, 'y', { duration: 0.55, ease: 'power3.out' });

      button.addEventListener('pointermove', function (event) {
        if (event.pointerType && event.pointerType !== 'mouse') return;
        var rect = button.getBoundingClientRect();
        var relX = event.clientX - (rect.left + rect.width / 2);
        var relY = event.clientY - (rect.top + rect.height / 2);
        xTo(clamp(-7, 7, relX * 0.22));
        yTo(clamp(-6, 6, relY * 0.34));
      });

      button.addEventListener('pointerleave', function () {
        xTo(0);
        yTo(0);
      });
    });

    var glow = doc.querySelector('.cursor-glow');
    if (glow) {
      var glowX = gsap.quickTo(glow, 'x', { duration: 0.6, ease: 'power3.out' });
      var glowY = gsap.quickTo(glow, 'y', { duration: 0.6, ease: 'power3.out' });

      window.addEventListener(
        'pointermove',
        function (event) {
          if (event.pointerType && event.pointerType !== 'mouse') return;
          glow.classList.add('is-on');
          glowX(event.clientX);
          glowY(event.clientY);
        },
        { passive: true }
      );

      doc.documentElement.addEventListener('mouseleave', function () {
        glow.classList.remove('is-on');
      });
    }
  }

  /* ====================================================================== */
  /*  Refresh triggers after layout settles                                 */
  /* ====================================================================== */

  if (hasST) {
    window.addEventListener('load', function () {
      ScrollTrigger.refresh();
    });
    if (doc.fonts && doc.fonts.ready) {
      doc.fonts.ready.then(function () {
        ScrollTrigger.refresh();
      });
    }
    window.setTimeout(function () {
      ScrollTrigger.refresh();
    }, 900);
  }
})();
