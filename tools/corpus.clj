(ns corpus
  "The conformance corpus runner: runs every case of test/corpus/**/cases.edn against the
  `dwa` command (DWA_BIN, else target/debug/dwa).

  A case file holds
    {:repos {\"notes\" {:origin \"https://github.com/alice/notes.git\"}  ; a git repository (branch: main, or :branch / :detached)
             \"bare\"  {}                                            ; one without a remote
             \"remote.git\" {:bare true}                             ; a bare repository (branch: main), such as a sync repository
             \"notes/sub\" :dir}                                     ; a plain folder
     :cases [{:name \"...\" :satisfy [session/start ...]
              :steps [{:at \"2026-12-03T09:00:00Z\" :in \"notes\" :run [\"start\" ...] ...}]}]}

  Each case runs in a fresh folder: its own state (DWA_HOME), and the folders of :repos plus
  `_`, a folder in no repository, where steps run unless :in names another. In :run, :json,
  :json-has, :out-has and :err-has, a string starting with \"{root}\" is expanded to that
  case's canonical root path (with native path separators). A step's keys:
    :run    the arguments
    :at     DWA_NOW for it, kept by the following steps until one gives another
    :env    more environment, such as {\"DWA_NOW\" \"garbage\"}
    :home   which state: a name, `main` unless given (each name is its own folder)
    :exit   :ok (default) or :fail (any non-zero status)
    :json   the exact JSON its standard output must hold
    :json-has  a JSON value the output must contain (maps by key, arrays item by item and as
            long, recursively)
    :out-has / :err-has  text its standard output / error must contain
    :err?   true: its standard error must say something
    :mv     [from to]: instead of running dwa, renames a path below the case's root, such as
            a sync repository to make it unreachable"
  (:require [babashka.fs :as fs]
            [cheshire.core :as json]
            [clojure.edn :as edn]
            [clojure.string :as str]
            [clojure.walk :as walk]))

(defn- bin []
  (or (System/getenv "DWA_BIN")
      (str (fs/absolutize (if (fs/windows?) "target/debug/dwa.exe" "target/debug/dwa")))))

(defn sh
  "Runs `cmd` (a vector) in `dir` with `env` added, as {:exit :out :err}. Leaves finding
  the program to the OS: babashka's own lookup trips over odd PATH entries."
  [dir env cmd]
  (let [pb (ProcessBuilder. ^java.util.List (mapv str cmd))]
    (.directory pb (java.io.File. (str dir)))
    (let [e (.environment pb)]
      (.remove e "TMUX")
      (.remove e "TMUX_PANE")
      (doseq [[k v] env]
        (if (nil? v) (.remove e k) (.put e k v))))
    (let [proc (.start pb)
          out (future (slurp (.getInputStream proc)))
          err (future (slurp (.getErrorStream proc)))]
      (.close (.getOutputStream proc))
      {:exit (.waitFor proc) :out @out :err @err})))

(defn- git [dir & args]
  (let [r (sh dir {} (into ["git"] args))]
    (when-not (zero? (:exit r)) (throw (ex-info (str "git " (str/join " " args) ": " (:err r)) {})))))

(defn- make-folders [root repos]
  (fs/create-dirs (fs/path root "_"))
  (doseq [[rel spec] (sort-by (comp count key) repos)
          :let [dir (fs/path root rel)]]
    (fs/create-dirs dir)
    (when (and (map? spec) (:bare spec))
      (git dir "init" "-q" "--bare" "-b" "main"))
    (when (and (map? spec) (not (:bare spec)))
      (git dir "init" "-q" "-b" (or (:branch spec) "main"))
      (when-let [o (:origin spec)] (git dir "remote" "add" "origin" o))
      (when (:detached spec)
        (git dir "-c" "user.name=Test" "-c" "user.email=test@example.com" "commit" "-q" "--allow-empty" "-m" "init")
        (git dir "checkout" "-q" "--detach")))))

(defn- expand-root [root x]
  (walk/postwalk
   (fn [v]
     (if (and (string? v) (str/starts-with? v "{root}"))
       (let [rest (subs v 6)]
         (cond
           (empty? rest) (str root)
           (str/starts-with? rest "/") (str (apply fs/path root (str/split (subs rest 1) #"/")))
           :else (str root rest)))
       v))
   x))

(defn- contains-json? [actual expected]
  (cond
    (and (map? expected) (map? actual))
    (every? (fn [[k v]] (and (contains? actual k) (contains-json? (get actual k) v))) expected)
    (and (sequential? expected) (sequential? actual))
    (and (= (count expected) (count actual)) (every? true? (map contains-json? actual expected)))
    :else (= actual expected)))

(defn- check-step [step {:keys [exit out err]}]
  (let [want-fail (= :fail (:exit step))
        parsed (delay (try (json/parse-string out) (catch Exception _ ::not-json)))]
    (cond-> []
      (and want-fail (zero? exit)) (conj "expected a failure, the command succeeded")
      (and (not want-fail) (not (zero? exit))) (conj (str "expected success, got exit " exit ": " (str/trim err)))
      (and (contains? step :json) (not= @parsed (:json step)))
      (conj (str "JSON differs\n      expected " (json/generate-string (:json step)) "\n      actual   " (str/trim out)))
      (and (contains? step :json-has) (not (contains-json? @parsed (:json-has step))))
      (conj (str "JSON lacks " (json/generate-string (:json-has step)) "\n      actual " (str/trim out)))
      (and (:out-has step) (not (str/includes? out (:out-has step)))) (conj (str "output lacks " (pr-str (:out-has step)) ": " (str/trim out)))
      (and (:err-has step) (not (str/includes? err (:err-has step)))) (conj (str "error lacks " (pr-str (:err-has step)) ": " (str/trim err)))
      (and (:err? step) (str/blank? err)) (conj "said nothing on standard error"))))

(defn- run-case [file group {:keys [name steps]} repos]
  (let [root (fs/real-path (fs/create-temp-dir {:prefix "dwa-corpus-"}))]
    (try
      (make-folders root repos)
      (loop [[step & more] steps, i 1, at nil, fails []]
        (if-not step
          fails
          (let [step (expand-root root step)
                at (or (:at step) at)
                home (str (fs/path root (str "home-" (or (:home step) "main"))))
                env (merge {"DWA_HOME" home
                            "GIT_CEILING_DIRECTORIES" (str root)}
                           (when at {"DWA_NOW" at})
                           (:env step))
                res (if-let [[from to] (:mv step)]
                      (do (fs/move (fs/path root from) (fs/path root to)) {:exit 0 :out "" :err ""})
                      (sh (fs/path root (or (:in step) "_")) env (into [(bin)] (:run step))))
                errs (check-step step res)]
            (recur more (inc i) at
                   (into fails (map #(str group "/" name " step " i " (dwa " (str/join " " (:run step)) "): " %) errs))))))
      (finally (fs/delete-tree root {:force true})))))

(defn build []
  (let [r (sh "." {} ["cargo" "build" "-q"])]
    (print (:err r))
    (when-not (zero? (:exit r)) (System/exit 1))))

(defn -main [& _]
  (let [files (sort (map str (fs/glob "test/corpus" "**/cases.edn")))
        results (for [f files
                      :let [data (edn/read-string (slurp f))
                            group (str (fs/file-name (fs/parent f)))]
                      c (:cases data)]
                  [(str group "/" (:name c)) (run-case f group c (:repos data))])
        fails (mapcat second results)]
    (doseq [m fails] (println "FAIL" m))
    (println (str (count results) " cases, " (count (filter (comp seq second) results)) " failing"))
    (System/exit (if (seq fails) 1 0))))
